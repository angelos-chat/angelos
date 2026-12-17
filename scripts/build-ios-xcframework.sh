#!/usr/bin/env bash
# Build the Rust core for iOS and package it as apps/ios/RustCore/hermes_core.xcframework, which
# the Xcode project (apps/ios/Angelos.xcodeproj) links; then the P2P worklet the app also needs
# (p2p-worklet/dist/ios: the bundle and its addons as .xcframeworks, scripts/build-p2p-worklet.sh
# --target ios, which needs Node.js 20 or later on PATH). macOS with Xcode only: the iOS SDKs come
# with Xcode, not with the Command Line Tools.
#
#   scripts/build-ios-xcframework.sh           release build: iPhone + Apple-silicon Simulator
#   scripts/build-ios-xcframework.sh --debug   debug build: quicker to compile, slower to run
#
# The Swift bindings (apps/ios/HermesCore/Generated, apps/ios/hermes_coreFFI) come from
# scripts/generate-swift-bindings.sh: run it first when the core's interface changes, or the app
# stops at launch with a checksum error. Xcode refuses to build with a worklet missing or older
# than p2p-worklet/src (scripts/embed-ios-p2p-worklet.sh).
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FFI_DIR="$ROOT/apps/ios/hermes_coreFFI"
OUT_DIR="$ROOT/apps/ios/RustCore"
XCFRAMEWORK="$OUT_DIR/hermes_core.xcframework"
CRATE="hermes-core"
LIB_NAME="hermes_core"
TARGETS=(aarch64-apple-ios aarch64-apple-ios-sim)
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-18.0}"

profile="release"
cargo_flags=(--locked --package "$CRATE" --lib --release)
case "${1:-}" in
    "") ;;
    --debug) profile="debug"; cargo_flags=(--locked --package "$CRATE" --lib) ;;
    -h|--help) sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
esac

if [[ "$profile" == "release" ]]; then
    # Cargo strips release builds, proc-macro dylibs included. With Rust 1.96 on macOS 27 the
    # stripped dylibs do not load ("mis-aligned LINKEDIT string pool"), and rustc then reports
    # "can't find crate" for each proc macro.
    export CARGO_PROFILE_RELEASE_STRIP="${CARGO_PROFILE_RELEASE_STRIP:-none}"
fi

[[ "$(uname -s)" == "Darwin" ]] || { echo "build-ios-xcframework.sh must run on macOS" >&2; exit 1; }
if ! xcrun --sdk iphoneos --show-sdk-path >/dev/null 2>&1; then
    echo "The iOS SDK is missing. Install Xcode, then run: sudo xcode-select -s /Applications/Xcode.app" >&2
    exit 1
fi

cd "$ROOT"
for t in "${TARGETS[@]}"; do
    rustup target add "$t" >/dev/null
    echo "==> cargo build ${cargo_flags[*]} --target $t"
    cargo build "${cargo_flags[@]}" --target "$t"
done

# The header plus a module map without the generated one's `link "hermes_core"` line (which the
# Linux test harness needs): Xcode links the library from the XCFramework itself, so an autolink
# entry would only add a linker warning.
headers="$(mktemp -d)"
trap 'rm -rf "$headers"' EXIT
cp "$FFI_DIR/${LIB_NAME}FFI.h" "$headers/"
cat > "$headers/module.modulemap" <<EOF
module ${LIB_NAME}FFI {
    header "${LIB_NAME}FFI.h"
    export *
}
EOF

libs=()
for t in "${TARGETS[@]}"; do
    libs+=(-library "$ROOT/target/$t/$profile/lib$LIB_NAME.a" -headers "$headers")
done
rm -rf "$XCFRAMEWORK"
mkdir -p "$OUT_DIR"
xcodebuild -create-xcframework "${libs[@]}" -output "$XCFRAMEWORK"
echo "==> wrote $XCFRAMEWORK ($profile)"

# P2P: the HyperDHT worklet, which the app runs on Bare Kit (V8).
bash "$ROOT/scripts/build-p2p-worklet.sh" --target ios \
    --out-bundle "$ROOT/p2p-worklet/dist/ios/p2p-worklet.bundle" \
    --out-addons "$ROOT/p2p-worklet/dist/ios/addons"
