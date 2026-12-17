#!/usr/bin/env bash
# Build hermes-core for the host and (re)generate the UniFFI Kotlin bindings consumed by apps/android.
#
#   scripts/generate-kotlin-bindings.sh           debug build of the host library + bindings
#   scripts/generate-kotlin-bindings.sh --check   fail if the committed bindings are stale
#
# Output:
#   apps/android/bindings/src/main/kotlin/tech/route/angelos/android/core/hermes_core.kt   Kotlin API (generated)
#
# Options (package name, immutable records) are in core/uniffi.toml. The bindings depend only on
# the exported interface, which is the same for every target and both TLS features, so the host
# build is enough; Gradle builds the Android libraries with cargo-ndk.
#
# Needs: cargo, and on Linux the OpenSSL development headers (the host build uses the default
# `tls-native` feature, i.e. openssl-sys; e.g. `libssl-dev` / `openssl-devel` / `openssl`).
# `--locked`: Cargo.lock must already match; this script never changes it.
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KOTLIN_ROOT="$ROOT/apps/android/bindings/src/main/kotlin"
PACKAGE_DIR="tech/route/angelos/android/core"
CRATE="hermes-core"
LIB_NAME="hermes_core"

check=0
for arg in "$@"; do
    case "$arg" in
        --check) check=1 ;;
        -h|--help) sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done

case "$(uname -s)" in
    Darwin) dylib_ext="dylib" ;;
    Linux)  dylib_ext="so" ;;
    *) echo "unsupported host: $(uname -s)" >&2; exit 1 ;;
esac

cd "$ROOT"

echo "==> cargo build --locked --package $CRATE"
cargo build --locked --package "$CRATE"
host_lib="$ROOT/target/debug/lib$LIB_NAME.$dylib_ext"
[[ -f "$host_lib" ]] || { echo "missing $host_lib" >&2; exit 1; }

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# --no-format: never run ktlint, so the output is the same on every host whatever is installed.
echo "==> uniffi-bindgen generate --language kotlin"
cargo run --quiet --locked --package "$CRATE" --bin uniffi-bindgen -- \
    generate --library "$host_lib" --language kotlin --no-format --out-dir "$tmp"

generated="$tmp/$PACKAGE_DIR/$LIB_NAME.kt"
[[ -f "$generated" ]] || { echo "uniffi-bindgen produced no $PACKAGE_DIR/$LIB_NAME.kt" >&2; exit 1; }

# uniffi's templates leave trailing whitespace and blank lines at the end. Strip them so the
# committed file passes `git diff --check` and --check compares the same normalised bytes on every
# host (portable sed: no -i).
sed -e 's/[[:space:]]*$//' "$generated" | sed -e :a -e '/^\n*$/{$d;N;ba' -e '}' > "$generated.norm"
mv "$generated.norm" "$generated"

# UniFFI 0.28's Kotlin error classes declare each field as a property and then override
# `Throwable.message` with a summary of the fields, which does not compile when a field is itself
# named `message` (seven HermesError variants; their Swift labels are used throughout the macOS
# app, so the core keeps the name). In such a variant the field becomes the override and the
# generated summary goes; every other line is left as generated.
awk '
    function flush(   i, field, getter, closes) {
        field = 0; getter = 0; closes = 0
        for (i = 1; i <= n; i++) {
            if (buf[i] ~ /^        val `message`: kotlin\.String,?$/) field = i
            if (buf[i] ~ /^        \) : [A-Za-z0-9_]+\(\) \{$/) closes = 1
            if (buf[i] == "        override val message" && buf[i + 1] ~ /^            get\(\) = "/) getter = i
        }
        if (!(field && closes && getter)) getter = -1
        for (i = 1; i <= n; i++) {
            if (i == getter || i == getter + 1) continue
            if (getter > 0 && i == field) sub(/val /, "override val ", buf[i])
            print buf[i]
        }
        if (getter > 0) fixed++
        n = 0
    }
    /^    class [A-Za-z0-9_]+\($/ { if (n) flush(); collecting = 1 }
    collecting { buf[++n] = $0; if ($0 == "    }") { flush(); collecting = 0 }; next }
    { print }
    END {
        if (n) flush()
        printf "==> error variants whose message field overrides Throwable.message: %d\n", fixed > "/dev/stderr"
    }
' "$generated" > "$generated.fixed"
mv "$generated.fixed" "$generated"

committed="$KOTLIN_ROOT/$PACKAGE_DIR/$LIB_NAME.kt"
if (( check )); then
    if ! cmp -s "$generated" "$committed"; then
        echo "stale: $committed"
        echo "run scripts/generate-kotlin-bindings.sh and commit the result" >&2
        exit 1
    fi
    echo "Kotlin bindings are up to date."
    exit 0
fi

mkdir -p "$KOTLIN_ROOT/$PACKAGE_DIR"
cp "$generated" "$committed"
echo "==> wrote $committed"
