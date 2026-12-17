#!/bin/sh
# Builds and launches a debug Angelos Dev.app bundle.
# Debug builds automatically find `node` and `p2p-worklet/src/index-stdio.cjs` in the repo checkout
# (and optionally honor ANGELOS_P2P_RUNTIME / ANGELOS_P2P_ENTRY in debug builds only).
set -eu

desktop_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
cd "$desktop_dir"
target_dir="${CARGO_TARGET_DIR:-"$desktop_dir/target"}"
cargo build --locked --target-dir "$target_dir"

bundle="$desktop_dir/target/Angelos Dev.app"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"
cp "$desktop_dir/Support/Info.plist" "$bundle/Contents/Info.plist"
cp "$desktop_dir/Support/THIRD_PARTY_NOTICES.txt" "$bundle/Contents/Resources/THIRD_PARTY_NOTICES.txt"
cp "$desktop_dir/assets/icons/LICENSE" "$bundle/Contents/Resources/LUCIDE_LICENSE.txt"
cp "$target_dir/debug/hermes-desktop" "$bundle/Contents/MacOS/hermes-desktop"
codesign --force --sign - "$bundle"
if [ "${1-}" = "--build-only" ]; then
    printf '%s\n' "$bundle"
else
    open -n "$bundle" --args "$@"
fi
