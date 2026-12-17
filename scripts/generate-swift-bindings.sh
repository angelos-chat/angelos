#!/usr/bin/env bash
# Build hermes-core for this host and (re)generate the UniFFI Swift bindings the iOS app uses.
#
#   scripts/generate-swift-bindings.sh             regenerate the bindings
#   scripts/generate-swift-bindings.sh --check     fail if the committed bindings are stale
#
# Outputs:
#   apps/ios/HermesCore/Generated/hermes_core.swift   Swift API (generated)
#   apps/ios/hermes_coreFFI/hermes_coreFFI.h          C header (generated)
#   apps/ios/hermes_coreFFI/module.modulemap          Clang module + link directive (Linux harness)
#
# The library the app links is built by scripts/build-ios-xcframework.sh.
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IOS_DIR="$ROOT/apps/ios"
SWIFT_OUT="$IOS_DIR/HermesCore/Generated"
FFI_OUT="$IOS_DIR/hermes_coreFFI"
CRATE="hermes-core"
LIB_NAME="hermes_core"

check=0
for arg in "$@"; do
    case "$arg" in
        --check) check=1 ;;
        -h|--help) sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done

# --locked: build exactly what Cargo.lock pins; never update it here.
cargo_flags=(--locked --package "$CRATE")

case "$(uname -s)" in
    Darwin) dylib_ext="dylib" ;;
    Linux)  dylib_ext="so" ;;
    *) echo "unsupported host: $(uname -s)" >&2; exit 1 ;;
esac

cd "$ROOT"

echo "==> cargo build ${cargo_flags[*]}"
cargo build "${cargo_flags[@]}"
host_lib="$ROOT/target/debug/lib$LIB_NAME.$dylib_ext"
[[ -f "$host_lib" ]] || { echo "missing $host_lib" >&2; exit 1; }

# Bindings depend only on the exported interface, so the host build is enough to generate them.
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "==> uniffi-bindgen generate --language swift"
cargo run --quiet "${cargo_flags[@]}" --bin uniffi-bindgen -- \
    generate --library "$host_lib" --language swift --out-dir "$tmp" 2>&1 \
    | grep -v "Unable to auto-format" || true

[[ -f "$tmp/$LIB_NAME.swift" && -f "$tmp/${LIB_NAME}FFI.h" ]] || { echo "uniffi-bindgen produced no output" >&2; exit 1; }

# uniffi's templates leave trailing whitespace (normally removed by swiftformat, which this script
# does not need). Strip it so the committed files pass `git diff --check`, and so --check compares
# the same normalised bytes on every host (portable sed: no -i).
for f in "$tmp/$LIB_NAME.swift" "$tmp/${LIB_NAME}FFI.h"; do
    sed -e 's/[[:space:]]*$//' "$f" > "$f.norm"
    mv "$f.norm" "$f"
done

# SwiftPM's systemLibrary target (scripts/test-swift-linux.sh) needs `module.modulemap`; the `link`
# line makes every consumer of the module link libhermes_core automatically. The iOS XCFramework
# carries its own copy without that line (scripts/build-ios-xcframework.sh).
cat > "$tmp/module.modulemap" <<EOF
module ${LIB_NAME}FFI {
    header "${LIB_NAME}FFI.h"
    link "$LIB_NAME"
    export *
}
EOF

if (( check )); then
    stale=0
    cmp -s "$tmp/$LIB_NAME.swift" "$SWIFT_OUT/$LIB_NAME.swift" || { echo "stale: $SWIFT_OUT/$LIB_NAME.swift"; stale=1; }
    cmp -s "$tmp/${LIB_NAME}FFI.h" "$FFI_OUT/${LIB_NAME}FFI.h" || { echo "stale: $FFI_OUT/${LIB_NAME}FFI.h"; stale=1; }
    cmp -s "$tmp/module.modulemap" "$FFI_OUT/module.modulemap" || { echo "stale: $FFI_OUT/module.modulemap"; stale=1; }
    (( stale )) && { echo "run scripts/generate-swift-bindings.sh and commit the result" >&2; exit 1; }
    echo "Swift bindings are up to date."
    exit 0
fi

mkdir -p "$SWIFT_OUT" "$FFI_OUT"
cp "$tmp/$LIB_NAME.swift" "$SWIFT_OUT/$LIB_NAME.swift"
cp "$tmp/${LIB_NAME}FFI.h" "$FFI_OUT/${LIB_NAME}FFI.h"
cp "$tmp/module.modulemap" "$FFI_OUT/module.modulemap"
echo "==> wrote $SWIFT_OUT/$LIB_NAME.swift"
echo "==> wrote $FFI_OUT/{${LIB_NAME}FFI.h,module.modulemap}"
