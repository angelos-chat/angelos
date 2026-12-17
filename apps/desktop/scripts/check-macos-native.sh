#!/usr/bin/env bash
# Cross-platform macOS native type-check for `apps/desktop/src/p2p/{camera,camera_state,pasteboard,qr_image,vision}.rs`.
#
# Runs `cargo check --target aarch64-apple-darwin --tests` from Linux (or macOS) against the EXACT
# pinned `objc2*`, `block2`, `dispatch2`, `tokio`, `zeroize`, `image`, and `rqrr` crate versions
# and feature flags from `apps/desktop/Cargo.toml` + `apps/desktop/Cargo.lock`, using an isolated
# scratch crate outside the repository (default: `/tmp/hn-qr-macos-scratch/maccheck`) with a thin
# local stub crate only for `hermes-core` (whose TLS/crypto deps require a native Apple C toolchain).
#
# Prerequisites on Linux:
#   rustup target add aarch64-apple-darwin
#
# Usage:
#   ./apps/desktop/scripts/check-macos-native.sh
#   MACCHECK_DIR=/tmp/custom-maccheck ./apps/desktop/scripts/check-macos-native.sh

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
DESKTOP_DIR="$(cd -- "${SCRIPT_DIR}/.." && pwd)"
SCRATCH_DIR="${MACCHECK_DIR:-/tmp/hn-qr-macos-scratch/maccheck}"
JOBS="${CARGO_BUILD_JOBS:-4}"

if ! rustup target list --installed | grep -qx 'aarch64-apple-darwin'; then
  echo "error: Rust target 'aarch64-apple-darwin' is not installed." >&2
  echo "hint: run 'rustup target add aarch64-apple-darwin' (or source your toolchain env)." >&2
  exit 1
fi

mkdir -p "${SCRATCH_DIR}/src" "${SCRATCH_DIR}/hermes_core_stub/src"

python3 - "${DESKTOP_DIR}" "${SCRATCH_DIR}" <<'PY'
import pathlib
import sys
import tomllib

desktop_dir = pathlib.Path(sys.argv[1]).resolve()
scratch_dir = pathlib.Path(sys.argv[2]).resolve()

cargo_toml = tomllib.loads((desktop_dir / "Cargo.toml").read_text(encoding="utf-8"))
cargo_lock = tomllib.loads((desktop_dir / "Cargo.lock").read_text(encoding="utf-8"))

# Resolve exact versions selected for `hermes-desktop` in `apps/desktop/Cargo.lock`.
desktop_pkg = next(
    p for p in cargo_lock["package"] if p["name"] == "hermes-desktop"
)
desktop_dep_versions: dict[str, str] = {}
packages_by_name: dict[str, list[str]] = {}
for pkg in cargo_lock["package"]:
    packages_by_name.setdefault(pkg["name"], []).append(pkg["version"])

for dep in desktop_pkg.get("dependencies", []):
    parts = dep.split()
    name = parts[0]
    if len(parts) >= 2:
        desktop_dep_versions[name] = parts[1]
    elif len(packages_by_name.get(name, [])) == 1:
        desktop_dep_versions[name] = packages_by_name[name][0]

# Collect declared specs (features, default-features) from Cargo.toml across both
# [dependencies] and [target.'cfg(target_os = "macos")'.dependencies].
declared: dict[str, object] = {}
declared.update(cargo_toml.get("dependencies", {}))
target_deps = (
    cargo_toml.get("target", {})
    .get('cfg(target_os = "macos")', {})
    .get("dependencies", {})
)
declared.update(target_deps)

wanted = [
    "block2",
    "dispatch2",
    "image",
    "objc2",
    "objc2-app-kit",
    "objc2-av-foundation",
    "objc2-core-foundation",
    "objc2-core-media",
    "objc2-core-video",
    "objc2-foundation",
    "objc2-quartz-core",
    "objc2-vision",
    "png",
    "rqrr",
    "tokio",
    "zeroize",
]

def fmt_dep(name: str) -> str:
    if name not in declared:
        raise SystemExit(f"missing expected dependency {name!r} in {desktop_dir / 'Cargo.toml'}")
    if name not in desktop_dep_versions:
        raise SystemExit(f"missing locked version for {name!r} in {desktop_dir / 'Cargo.lock'}")
    version = desktop_dep_versions[name]
    spec = declared[name]
    fields = [f'version = "={version}"']
    if isinstance(spec, dict):
        if "default-features" in spec:
            val = "true" if spec["default-features"] else "false"
            fields.append(f"default-features = {val}")
        if "features" in spec:
            feats = ", ".join(f'"{f}"' for f in spec["features"])
            fields.append(f"features = [{feats}]")
    return f'{name} = {{ {", ".join(fields)} }}'

edition = cargo_toml["package"].get("edition", "2024")
deps_block = "\n".join(fmt_dep(name) for name in wanted)

stub_manifest = f"""[package]
name = "hermes-core"
version = "0.1.0"
edition = "{edition}"
publish = false
"""
(scratch_dir / "hermes_core_stub" / "Cargo.toml").write_text(stub_manifest, encoding="utf-8")

stub_lib = """//! Minimal `hermes_core` API stub for macOS cross-target type-checking on Linux.
#![allow(dead_code)]

use std::fmt;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct P2pInvitePreview {
    pub server_key: String,
    pub server_fingerprint: String,
    pub invite_id: String,
    pub expires_at: u64,
    pub likely_expired: bool,
    pub name_hint: Option<String>,
    pub bootstrap: Option<Vec<String>>,
}

pub struct P2pInviteSecret;

impl P2pInviteSecret {
    pub fn reveal(&self) -> String {
        String::new()
    }
}

#[derive(Clone)]
pub struct P2pPairingInput {
    pub secret: Arc<P2pInviteSecret>,
    pub preview: P2pInvitePreview,
    pub from_link: bool,
}

impl fmt::Debug for P2pPairingInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("P2pPairingInput")
            .field("preview", &self.preview)
            .field("from_link", &self.from_link)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum P2pPairingInputError {
    NotHermes { message: String },
    Other { message: String },
}

impl P2pPairingInputError {
    pub fn message(&self) -> &str {
        match self {
            Self::NotHermes { message } | Self::Other { message } => message,
        }
    }
}

pub fn parse_p2p_pairing_input_at(
    _input: String,
    _now_unix_secs: u64,
) -> Result<P2pPairingInput, P2pPairingInputError> {
    Err(P2pPairingInputError::NotHermes {
        message: String::new(),
    })
}

pub mod p2p {
    pub mod invite {
        pub fn encode_invite_code(
            _server_key: &str,
            _token: &[u8; 32],
            _expires_at: u64,
            _name_hint: Option<&str>,
            _bootstrap: Option<&[String]>,
        ) -> Result<(String, String), String> {
            Ok((String::new(), String::new()))
        }
    }
}
"""
(scratch_dir / "hermes_core_stub" / "src" / "lib.rs").write_text(stub_lib, encoding="utf-8")

manifest = f"""[workspace]

[package]
name = "angelos-macos-native-check"
version = "0.1.0"
edition = "{edition}"
publish = false

[dependencies]
hermes-core = {{ path = "hermes_core_stub" }}
{deps_block}
"""

(scratch_dir / "Cargo.toml").write_text(manifest, encoding="utf-8")

p2p_src = desktop_dir / "src" / "p2p"

lib_rs = f"""//! Isolated macOS-target type-check harness for Angelos native camera, pasteboard, and Vision modules.
#![allow(dead_code)]

pub mod p2p {{
    #[path = "{p2p_src / 'camera.rs'}"]
    pub mod camera;
    #[path = "{p2p_src / 'camera_state.rs'}"]
    pub mod camera_state;
    #[path = "{p2p_src / 'pasteboard.rs'}"]
    pub mod pasteboard;
    #[path = "{p2p_src / 'qr_image.rs'}"]
    pub mod qr_image;
    #[path = "{p2p_src / 'vision.rs'}"]
    pub mod vision;
}}
"""

(scratch_dir / "src" / "lib.rs").write_text(lib_rs, encoding="utf-8")

# Seed scratch `Cargo.lock` with all registry packages from `apps/desktop/Cargo.lock` so
# transitive dependency versions stay pinned to the desktop lockfile instead of floating.
lock_version = cargo_lock.get("version", 4)
lock_lines = [
    "# Automatically seeded from apps/desktop/Cargo.lock for transitive version pinning.",
    f"version = {lock_version}",
    "",
]
for pkg in cargo_lock.get("package", []):
    src = pkg.get("source")
    if not isinstance(src, str) or not src.startswith("registry+"):
        continue
    lock_lines.append("[[package]]")
    lock_lines.append(f'name = "{pkg["name"]}"')
    lock_lines.append(f'version = "{pkg["version"]}"')
    lock_lines.append(f'source = "{src}"')
    if "checksum" in pkg:
        lock_lines.append(f'checksum = "{pkg["checksum"]}"')
    deps = pkg.get("dependencies")
    if deps:
        lock_lines.append("dependencies = [")
        for d in deps:
            lock_lines.append(f' "{d}",')
        lock_lines.append("]")
    lock_lines.append("")
(scratch_dir / "Cargo.lock").write_text("\n".join(lock_lines), encoding="utf-8")
PY

echo "Checking macOS native P2P modules against aarch64-apple-darwin in ${SCRATCH_DIR}..."
CARGO_ARGS=(
  check
  --manifest-path "${SCRATCH_DIR}/Cargo.toml"
  --target aarch64-apple-darwin
  --tests
  -j "${JOBS}"
)
if [[ "${MACCHECK_OFFLINE:-0}" == "1" ]]; then
  CARGO_ARGS+=(--offline)
fi

cargo "${CARGO_ARGS[@]}"
