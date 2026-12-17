#!/usr/bin/env bash
# Xcode build phase of the iOS app (Angelos.xcodeproj, "Embed P2P Worklet Addons"; not run by hand).
#
# The P2P worklet's native addons are frameworks that Bare loads by name at run time (the
# bundle's `linked:` addons): this puts each one into Angelos.app/Frameworks, the slice of the
# platform being built (device or Simulator) from the .xcframeworks bare-link made, and signs it
# like the app. The bundle itself, p2p-worklet.bundle, is one of the app's resources.
#
# Fails, so the build does, when the worklet bundle or its addons are missing or older than
# p2p-worklet sources/lockfile:
#   scripts/build-p2p-worklet.sh --target ios \
#     --out-bundle p2p-worklet/dist/ios/p2p-worklet.bundle --out-addons p2p-worklet/dist/ios/addons
# (scripts/build-ios-xcframework.sh runs it too).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORKLET_DIR="$ROOT/p2p-worklet"
DIST="$WORKLET_DIR/dist/ios"
BUILD_HINT="scripts/build-p2p-worklet.sh --target ios --out-bundle p2p-worklet/dist/ios/p2p-worklet.bundle --out-addons p2p-worklet/dist/ios/addons"

if ! bash "$ROOT/scripts/build-p2p-worklet.sh" --check --out-bundle "$DIST/p2p-worklet.bundle"; then
    echo "error: the P2P worklet is missing or stale; build it with: $BUILD_HINT" >&2
    exit 1
fi

# bare-link names each slice after its hosts: ios-arm64 (devices), ios-arm64-simulator.
case "${PLATFORM_NAME:?}" in
    iphoneos) slice="ios-arm64" ;;
    iphonesimulator) slice="ios-arm64-simulator" ;;
    *) echo "error: the P2P worklet has no addons for $PLATFORM_NAME" >&2; exit 1 ;;
esac

dest="${TARGET_BUILD_DIR:?}/${FRAMEWORKS_FOLDER_PATH:?}"
mkdir -p "$dest"

shopt -s nullglob
xcframeworks=("$DIST"/addons/*.xcframework)
if [[ ${#xcframeworks[@]} -eq 0 ]]; then
    echo "error: no P2P addons in $DIST/addons; build them with: $BUILD_HINT" >&2
    exit 1
fi

# Fail if any linked .xcframework predates package.json or package-lock.json.
for xcframework in "${xcframeworks[@]}"; do
    stamp="$xcframework/Info.plist"
    [[ -f "$stamp" ]] || stamp="$xcframework"
    for src in "$WORKLET_DIR/package.json" "$WORKLET_DIR/package-lock.json"; do
        if [[ "$src" -nt "$stamp" ]]; then
            echo "error: stale P2P addon $(basename "$xcframework") is older than $src; rebuild with: $BUILD_HINT" >&2
            exit 1
        fi
    done
done

embedded=()
count=0
for xcframework in "${xcframeworks[@]}"; do
    frameworks=("$xcframework/$slice"/*.framework)
    if [[ ${#frameworks[@]} -ne 1 ]]; then
        echo "error: $(basename "$xcframework") has no $slice slice; rebuild with: $BUILD_HINT" >&2
        exit 1
    fi
    name="$(basename "${frameworks[0]}")"
    rm -rf "${dest:?}/$name"
    cp -R "${frameworks[0]}" "$dest/"
    # As Xcode's own Embed Frameworks phase does: the app's identity, or ad hoc in the Simulator.
    if [[ "${CODE_SIGNING_ALLOWED:-NO}" == "YES" && -n "${EXPANDED_CODE_SIGN_IDENTITY:-}" ]]; then
        # shellcheck disable=SC2086 # OTHER_CODE_SIGN_FLAGS holds several flags.
        /usr/bin/codesign --force --sign "$EXPANDED_CODE_SIGN_IDENTITY" ${OTHER_CODE_SIGN_FLAGS:-} \
            --preserve-metadata=identifier,entitlements "$dest/$name"
    fi
    embedded+=("$name")
    count=$((count + 1))
done

# Prune any versioned P2P addon framework embedded by an earlier incremental Xcode build.
if [[ -n "${DERIVED_FILE_DIR:-}" ]]; then
    mkdir -p "$DERIVED_FILE_DIR"
    manifest="$DERIVED_FILE_DIR/hermes-p2p-addons.manifest"
    if [[ -f "$manifest" ]]; then
        while IFS= read -r prev; do
            [[ -n "$prev" ]] || continue
            keep=0
            for cur in "${embedded[@]}"; do
                if [[ "$cur" == "$prev" ]]; then
                    keep=1
                    break
                fi
            done
            if (( ! keep )); then
                rm -rf "${dest:?}/$prev"
            fi
        done < "$manifest"
    fi
    printf '%s\n' "${embedded[@]}" > "$manifest"
fi

echo "Embedded $count P2P addon frameworks ($slice) in $FRAMEWORKS_FOLDER_PATH"
