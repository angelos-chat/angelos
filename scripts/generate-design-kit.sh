#!/usr/bin/env bash
# (Re)generate the shared design tokens (core/src/design/tokens.rs) and the bot face paths, gaze and expression tables
# (core/src/design/bot_mark.rs) as plain constants for the phones.
#
#   scripts/generate-design-kit.sh           regenerate
#   scripts/generate-design-kit.sh --check   fail if the committed files are stale
#
# Outputs (generated, never edited by hand):
#   apps/android/designsystem/src/main/kotlin/tech/route/angelos/android/designsystem/generated/{MonoTokens,BotMarkPaths}.kt
#   apps/ios/Angelos/Model/Generated/{MonoTokens,BotMarkPaths}.swift
#
# The desktop reads `hermes_core::design::{tokens,bot_mark}` directly. Nothing here goes through
# UniFFI: the bindings do not change with the tokens or paths, and the phones read them without
# loading the core. `--check` runs in Android's build (`:designsystem:checkDesignKit`) and in
# scripts/test-swift-linux.sh.
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KOTLIN_OUT="$ROOT/apps/android/designsystem/src/main/kotlin/tech/route/angelos/android/designsystem/generated"
SWIFT_OUT="$ROOT/apps/ios/Angelos/Model/Generated"
CRATE="hermes-core"

check=0
for arg in "$@"; do
    case "$arg" in
        --check) check=1 ;;
        -h|--help) sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done

cd "$ROOT"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# --locked: build exactly what Cargo.lock pins; never update it here.
echo "==> cargo run --locked --package $CRATE --bin design-kit"
cargo run --quiet --locked --package "$CRATE" --bin design-kit -- --out-dir "$tmp"

outputs=("$KOTLIN_OUT/MonoTokens.kt" "$KOTLIN_OUT/BotMarkPaths.kt" "$SWIFT_OUT/MonoTokens.swift" "$SWIFT_OUT/BotMarkPaths.swift")

if (( check )); then
    stale=0
    for out in "${outputs[@]}"; do
        cmp -s "$tmp/$(basename "$out")" "$out" || { echo "stale: $out"; stale=1; }
    done
    (( stale )) && { echo "run scripts/generate-design-kit.sh and commit the result" >&2; exit 1; }
    echo "Design tokens and bot mark paths are up to date."
    exit 0
fi

mkdir -p "$KOTLIN_OUT" "$SWIFT_OUT"
for out in "${outputs[@]}"; do
    cp "$tmp/$(basename "$out")" "$out"
    echo "==> wrote $out"
done
