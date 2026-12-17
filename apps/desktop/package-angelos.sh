#!/bin/sh
# Builds the Rust macOS app as Angelos.app (`tech.route.macos.angelos`) into apps/desktop/target/.
# Does not install it:
#
#   PROVISIONING_PROFILE=/path/to/Angelos.provisionprofile \
#     [TEAM_ID=...] [SIGN_IDENTITY=...] [NOTARY_PROFILE=...] \
#     apps/desktop/package-angelos.sh [--runtime BARE]... [--without-p2p]
#
# The version and build number come from Support/Info.plist; raise the build for every build
# you hand out.
#
# P2P ships in Contents/Resources/p2p/: the pinned Holepunch bare runtime (verified against
# p2p-worklet/bare-runtime.json and package-lock.json), the worklet bundle and its native *.bare
# addons, built via scripts/build-p2p-worklet.sh --target desktop (Node.js builds it; the packaged
# app does not need Node). Optional --runtime overrides supply local bare binaries (still verified
# against the pinned SHA-256 checksums; pass once per architecture to merge them). --without-p2p
# builds the app without P2P.
#
# Provisioned Developer ID signing and notarization (Keychain N7):
#   - Developer ID builds require PROVISIONING_PROFILE (a macOS Developer ID `.provisionprofile`
#     for the explicit App ID `tech.route.macos.angelos`). TEAM_ID is verified against the profile
#     if set, or read from the profile otherwise.
#   - Before signing, the profile is decoded (`security cms -D -i`) and verified for bundle id,
#     team id, non-expiration, and signing certificate inclusion, then embedded as
#     `Contents/embedded.provisionprofile`.
#   - App entitlements (`com.apple.application-identifier`, `com.apple.developer.team-identifier`,
#     `keychain-access-groups`) are generated from `Support/Angelos-DeveloperID.entitlements.in`.
#   - Signs *.bare addons, bare (with hardened runtime + JIT entitlement), and Angelos.app with
#     --options runtime (plus --timestamp when signing with Developer ID).
#   - Optional notarization & stapling: set NOTARY_PROFILE (an `xcrun notarytool store-credentials`
#     keychain profile name). Requires provisioned Developer ID signing. Passwords are never
#     taken via argv.
#   - For an unprovisioned local/ad-hoc development bundle, pass SIGN_IDENTITY=- (or a local
#     non-Developer-ID identity) without PROVISIONING_PROFILE.
set -eu

# Paths given here stay right after the cd below.
here=$(pwd)
with_p2p=yes
for arg in "$@"; do
    shift
    case $arg in
    --without-p2p) with_p2p=no ;;
    -* | /*) set -- "$@" "$arg" ;;
    *) set -- "$@" "$here/$arg" ;;
    esac
done

case "${PROVISIONING_PROFILE:-}" in
"" | /*) profile_path="${PROVISIONING_PROFILE:-}" ;;
*) profile_path="$here/$PROVISIONING_PROFILE" ;;
esac

if [ -n "$profile_path" ] && [ ! -f "$profile_path" ]; then
    printf 'error: PROVISIONING_PROFILE does not exist: %s\n' "$profile_path" >&2
    exit 1
fi

if [ -z "${NOTARY_PROFILE:-}" ] && { [ -n "${APPLE_ID:-}" ] || [ -n "${APPLE_APP_PASSWORD:-}" ]; }; then
    printf 'error: store credentials in Keychain with `xcrun notarytool store-credentials <profile>` and set NOTARY_PROFILE instead of passing passwords on the command line\n' >&2
    exit 1
fi

desktop=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
cd "$desktop"

stage_dir=$(mktemp -d "${TMPDIR:-/tmp}/angelos-package.XXXXXX")
trap 'rm -rf "$stage_dir"' EXIT HUP INT TERM

# Extract unique `<UPPER_SHA1>\t<CN>` lines from `security find-identity` output matching a query mode.
# Deduplicates identical SHA-1 fingerprints (e.g. a trusted cert listed in both "Matching identities"
# and "Valid identities only" when `security find-identity` runs without `-v`) while preserving
# distinct certificates (different SHA-1s) so ambiguous/renewed matches are still rejected:
#   - `sign`:    exact 40-hex SHA-1 match (case-insensitive) OR substring match on CN (matching codesign)
#   - `team`:    Developer ID Application cert whose CN contains `(<TEAM_ID>)`
#   - `exact`:   exact CN match
#   - `dev_id`:  any Developer ID Application cert
match_identities() {
    mode="$1"
    query="$2"
    raw_list="$3"
    printf '%s\n' "$raw_list" | MATCH_MODE="$mode" MATCH_QUERY="$query" awk '
        $1 ~ /^[0-9]+\)$/ && length($2) == 40 && $2 ~ /^[0-9A-Fa-f]+$/ {
            first_q = index($0, "\"")
            if (first_q == 0) next
            rest = substr($0, first_q + 1)
            last_q = 0
            for (i = length(rest); i >= 1; i--) {
                if (substr(rest, i, 1) == "\"") {
                    last_q = i
                    break
                }
            }
            if (last_q == 0) next
            sha = toupper($2)
            if (seen[sha]++) next
            cn = substr(rest, 1, last_q - 1)
            mode = ENVIRON["MATCH_MODE"]
            q = ENVIRON["MATCH_QUERY"]
            if (mode == "sign") {
                if (length(q) == 40 && q ~ /^[0-9A-Fa-f]+$/) {
                    if (sha == toupper(q)) printf "%s\t%s\n", sha, cn
                } else if (length(q) > 0 && index(cn, q) > 0) {
                    printf "%s\t%s\n", sha, cn
                }
            } else if (mode == "team") {
                if (substr(cn, 1, 25) == "Developer ID Application:" && index(cn, "(" q ")") > 0) {
                    printf "%s\t%s\n", sha, cn
                }
            } else if (mode == "exact") {
                if (cn == q) printf "%s\t%s\n", sha, cn
            } else if (mode == "dev_id") {
                if (substr(cn, 1, 25) == "Developer ID Application:") {
                    printf "%s\t%s\n", sha, cn
                }
            }
        }
    '
}

count_matches() {
    printf '%s\n' "$1" | awk 'NF { c++ } END { print c + 0 }'
}

# Resolve signing identity (Developer ID first or SIGN_IDENTITY override, else local dev, else ad hoc).
# Every certificate identity is resolved to its unique 40-hex SHA-1 hash and classified from the
# resolved certificate CN (never from raw SIGN_IDENTITY substrings), rejecting unresolved or
# ambiguous (e.g. renewed) matches before building.
dev_id=no
sign_sha1=""
if [ -n "${SIGN_IDENTITY:-}" ]; then
    if [ "$SIGN_IDENTITY" = "-" ]; then
        name="ad hoc"
        identity="-"
        dev_id=no
    else
        valid_ids=$(security find-identity -v -p codesigning 2>/dev/null || true)
        matched_lines=$(match_identities sign "$SIGN_IDENTITY" "$valid_ids")
        match_count=$(count_matches "$matched_lines")
        matched_valid=yes
        if [ "$match_count" -eq 0 ]; then
            all_ids=$(security find-identity -p codesigning 2>/dev/null || true)
            matched_lines=$(match_identities sign "$SIGN_IDENTITY" "$all_ids")
            match_count=$(count_matches "$matched_lines")
            matched_valid=no
        fi
        if [ "$match_count" -eq 0 ]; then
            printf 'error: SIGN_IDENTITY %s did not match any codesigning identity in Keychain (run `security find-identity -p codesigning`, or set SIGN_IDENTITY=- for an ad-hoc build)\n' "$SIGN_IDENTITY" >&2
            exit 1
        elif [ "$match_count" -gt 1 ]; then
            printf 'error: SIGN_IDENTITY %s matches %s codesigning identities; pass the exact 40-hex SHA-1 hash instead\n' "$SIGN_IDENTITY" "$match_count" >&2
            exit 1
        fi
        sign_sha1=$(printf '%s\n' "$matched_lines" | awk -F '\t' 'NF { print $1; exit }')
        name=$(printf '%s\n' "$matched_lines" | awk -F '\t' 'NF { print $2; exit }')
        identity="$sign_sha1"
        case $name in
        "Developer ID Application:"*)
            if [ "$matched_valid" != yes ]; then
                printf 'error: SIGN_IDENTITY %s matched only an invalid/untrusted Developer ID Application certificate (%s); install a valid Developer ID certificate (check `security find-identity -v -p codesigning`)\n' "$SIGN_IDENTITY" "$name" >&2
                exit 1
            fi
            dev_id=yes
            ;;
        *)
            dev_id=no
            ;;
        esac
    fi
else
    valid_ids=$(security find-identity -v -p codesigning 2>/dev/null || true)
    if [ -n "${TEAM_ID:-}" ]; then
        matched_lines=$(match_identities team "$TEAM_ID" "$valid_ids")
        match_count=$(count_matches "$matched_lines")
        if [ "$match_count" -gt 1 ]; then
            printf 'error: multiple Developer ID Application certificates match TEAM_ID %s; set SIGN_IDENTITY to the exact 40-hex SHA-1 hash\n' "$TEAM_ID" >&2
            exit 1
        elif [ "$match_count" -eq 1 ]; then
            sign_sha1=$(printf '%s\n' "$matched_lines" | awk -F '\t' 'NF { print $1; exit }')
            name=$(printf '%s\n' "$matched_lines" | awk -F '\t' 'NF { print $2; exit }')
            identity="$sign_sha1"
            dev_id=yes
        else
            printf 'error: no valid Developer ID Application certificate found in Keychain for TEAM_ID %s\n' "$TEAM_ID" >&2
            exit 1
        fi
    else
        default_name='Developer ID Application: Route Technologies, Lda (AS64UWLBLD)'
        default_matches=$(match_identities exact "$default_name" "$valid_ids")
        default_count=$(count_matches "$default_matches")
        if [ "$default_count" -gt 1 ]; then
            printf 'error: multiple valid Developer ID Application certificates match "%s"; set SIGN_IDENTITY to the exact 40-hex SHA-1 hash\n' "$default_name" >&2
            exit 1
        elif [ "$default_count" -eq 1 ]; then
            sign_sha1=$(printf '%s\n' "$default_matches" | awk -F '\t' 'NF { print $1; exit }')
            name="$default_name"
            identity="$sign_sha1"
            dev_id=yes
        elif [ -n "$profile_path" ]; then
            matched_lines=$(match_identities dev_id "" "$valid_ids")
            match_count=$(count_matches "$matched_lines")
            if [ "$match_count" -eq 1 ]; then
                sign_sha1=$(printf '%s\n' "$matched_lines" | awk -F '\t' 'NF { print $1; exit }')
                name=$(printf '%s\n' "$matched_lines" | awk -F '\t' 'NF { print $2; exit }')
                identity="$sign_sha1"
                dev_id=yes
            elif [ "$match_count" -gt 1 ]; then
                printf 'error: multiple valid Developer ID Application certificates found in Keychain; set SIGN_IDENTITY to the exact 40-hex SHA-1 hash matching PROVISIONING_PROFILE\n' >&2
                exit 1
            else
                printf 'error: no valid Developer ID Application certificate found in Keychain matching PROVISIONING_PROFILE\n' >&2
                exit 1
            fi
        else
            local_ids=$(security find-identity -p codesigning 2>/dev/null || true)
            local_matches=$(match_identities exact "Canivete Dev" "$local_ids")
            local_count=$(count_matches "$local_matches")
            if [ "$local_count" -gt 1 ]; then
                printf 'error: multiple codesigning certificates match "Canivete Dev"; set SIGN_IDENTITY to the exact 40-hex SHA-1 hash or -\n' >&2
                exit 1
            elif [ "$local_count" -eq 1 ]; then
                sign_sha1=$(printf '%s\n' "$local_matches" | awk -F '\t' 'NF { print $1; exit }')
                name="Canivete Dev"
                identity="$sign_sha1"
                dev_id=no
            else
                name="ad hoc"
                identity="-"
                dev_id=no
            fi
        fi
    fi
fi

if [ "$dev_id" = yes ] && [ -z "$profile_path" ]; then
    printf 'error: Developer ID signing requires PROVISIONING_PROFILE=/path/to/Angelos.provisionprofile for Data Protection Keychain entitlements (N7). Set SIGN_IDENTITY=- for an unprovisioned local/ad-hoc build.\n' >&2
    exit 1
fi

if [ "$dev_id" != yes ] && [ -n "$profile_path" ]; then
    printf 'error: PROVISIONING_PROFILE requires a Developer ID Application signing identity (got %s)\n' "$name" >&2
    exit 1
fi

if [ -n "${NOTARY_PROFILE:-}" ] && [ "$dev_id" != yes ]; then
    printf 'error: notarization requires Developer ID signing (got %s)\n' "$name" >&2
    exit 1
fi

# Verify the provisioning profile and generate Developer ID entitlements before building/signing.
app_entitlements=""
verified_team=""
bundle_id="tech.route.macos.angelos"
if [ "$dev_id" = yes ]; then
    if [ -z "$sign_sha1" ]; then
        printf 'error: could not resolve 40-hex SHA-1 fingerprint for signing identity %s\n' "$name" >&2
        exit 1
    fi
    decoded_profile="$stage_dir/profile.plist"
    if ! security cms -D -i "$profile_path" >"$decoded_profile"; then
        printf 'error: failed to decode provisioning profile with `security cms -D -i`: %s\n' "$profile_path" >&2
        exit 1
    fi
    app_entitlements="$stage_dir/Angelos.entitlements"
    if [ -n "${TEAM_ID:-}" ]; then
        verified_team=$(python3 "$desktop/Support/verify-provisioning-profile.py" \
            --plist "$decoded_profile" \
            --bundle-id "$bundle_id" \
            --cert-sha1 "$sign_sha1" \
            --team-id "$TEAM_ID" \
            --template "$desktop/Support/Angelos-DeveloperID.entitlements.in" \
            --out-entitlements "$app_entitlements")
    else
        verified_team=$(python3 "$desktop/Support/verify-provisioning-profile.py" \
            --plist "$decoded_profile" \
            --bundle-id "$bundle_id" \
            --cert-sha1 "$sign_sha1" \
            --template "$desktop/Support/Angelos-DeveloperID.entitlements.in" \
            --out-entitlements "$app_entitlements")
    fi
fi

cargo build --release --locked

app="$desktop/target/Angelos.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/hermes-desktop "$app/Contents/MacOS/HermesNative"
cp Support/Hermes.icns "$app/Contents/Resources/"
cp Support/THIRD_PARTY_NOTICES.txt "$app/Contents/Resources/THIRD_PARTY_NOTICES.txt"
cp assets/icons/LICENSE "$app/Contents/Resources/LUCIDE_LICENSE.txt"
sed -e 's/hermes-desktop/HermesNative/' \
    -e "s/tech\.route\.hermes\.desktop\.dev/$bundle_id/" \
    Support/Info.plist >"$app/Contents/Info.plist"
plutil -insert CFBundleIconFile -string Hermes.icns "$app/Contents/Info.plist"
plutil -insert AngelosRustBuild -bool true "$app/Contents/Info.plist"

if [ "$dev_id" = yes ]; then
    # Embed the verified Developer ID provisioning profile before sealing the app signature.
    cp "$profile_path" "$app/Contents/embedded.provisionprofile"
fi

p2p="$app/Contents/Resources/p2p"
if [ "$with_p2p" = yes ]; then
    # Only --runtime pairs are left in the arguments here.
    "$desktop/../../scripts/build-p2p-worklet.sh" --target desktop \
        --out-bundle "$p2p/p2p-worklet.bundle" "$@"
fi

if [ "$dev_id" = yes ]; then
    p2p_entitlements="$desktop/Support/P2pRuntime.entitlements"
else
    # No Team ID: the P2P runtime must load addons signed without one.
    p2p_entitlements="$desktop/Support/P2pRuntime-local.entitlements"
fi

sign_code() {
    if [ "$dev_id" = yes ]; then
        codesign --force --options runtime --timestamp --sign "$identity" "$@"
    else
        codesign --force --options runtime --sign "$identity" "$@"
    fi
}

if [ -d "$p2p" ]; then
    # The runtime and its addons are code: each gets the hardened runtime (and timestamp for
    # Developer ID), before the outer app bundle that seals them.
    if [ "$dev_id" = yes ]; then
        find "$p2p/node_modules" -type f -name '*.bare' \
            -exec codesign --force --options runtime --timestamp --sign "$identity" {} +
    else
        find "$p2p/node_modules" -type f -name '*.bare' \
            -exec codesign --force --options runtime --sign "$identity" {} +
    fi
    sign_code --entitlements "$p2p_entitlements" "$p2p/bare"
    # As it ships, signed: with nothing on stdin the worklet says ready and stops.
    smoke=$(printf '' | "$p2p/bare" "$p2p/p2p-worklet.bundle" 2>&1 | LC_ALL=C tr -d '\000') || true
    case $smoke in
    *'"op":"ready"'*) ;;
    *)
        printf 'error: the signed P2P runtime did not start the worklet:\n%s\n' "$smoke" >&2
        exit 1
        ;;
    esac
fi

if [ "$dev_id" = yes ]; then
    sign_code --entitlements "$app_entitlements" "$app"
else
    # Local/ad-hoc builds still use --options runtime, so they need the camera-only entitlements
    # plist (no keychain-access-groups / application-identifier).
    sign_code --entitlements "$desktop/Support/Angelos-local.entitlements" "$app"
fi
codesign --verify --deep --strict "$app"

if [ -n "${NOTARY_PROFILE:-}" ]; then
    zip_path="$stage_dir/Angelos.zip"
    ditto -c -k --keepParent "$app" "$zip_path"
    xcrun notarytool submit "$zip_path" --keychain-profile "$NOTARY_PROFILE" --wait
    xcrun stapler staple "$app"
    xcrun stapler validate "$app"
    spctl --assess --type execute --verbose=4 "$app"
    echo "$app ($name, team $verified_team, provisioned, notarized)"
elif [ "$dev_id" = yes ]; then
    echo "$app ($name, team $verified_team, provisioned, not notarized; set NOTARY_PROFILE to notarize and staple)"
else
    echo "$app ($name, unprovisioned local/dev build)"
fi
