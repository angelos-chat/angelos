#!/usr/bin/env bash
# Build the shared Bare P2P worklet bundle and link native addons (N10).
#
# Usage:
#   scripts/build-p2p-worklet.sh --target android --out-bundle <file> --out-addons <dir> [--offline]
#   scripts/build-p2p-worklet.sh --target ios     --out-bundle <file> --out-addons <dir> [--offline]
#   scripts/build-p2p-worklet.sh --target linux-jvm --out-bundle <file> [--out-addons <dir>] [--offline]
#   scripts/build-p2p-worklet.sh --target desktop --out-bundle <dir>/p2p-worklet.bundle [--arch universal|darwin-arm64|darwin-x64] [--runtime <bare>]... [--offline]
#   scripts/build-p2p-worklet.sh --check --out-bundle <file>
#
# Skips `npm ci` when `p2p-worklet/node_modules` already matches `p2p-worklet/package-lock.json`.
# Never commits built bundles or `node_modules`. Requires Node.js 20+ on PATH. The iOS app builds
# with p2p-worklet/dist/ios/{p2p-worklet.bundle,addons}.
#
# `desktop` is Angelos's macOS GPUI app: the stdio entry packed with its darwin addons beside the
# bundle and the pinned Holepunch `bare` runtime verified against `p2p-worklet/bare-runtime.json`
# and `p2p-worklet/package-lock.json` (`--arch universal` by default merges arm64 + x86_64 via
# `lipo` on macOS; `--runtime` overrides are still verified against the pinned SHA-256 checksums).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORKLET_DIR="$ROOT/p2p-worklet"
ENTRY="$WORKLET_DIR/src/index.cjs"
STDIO_ENTRY="$WORKLET_DIR/src/index-stdio.cjs"
LOCKFILE="$WORKLET_DIR/package-lock.json"
RUNTIME_MANIFEST="$WORKLET_DIR/bare-runtime.json"
STAMP="$WORKLET_DIR/node_modules/.hermes-lock.sha256"

target=""
out_bundle=""
out_addons=""
desktop_arch="universal"
offline=0
check=0
# bash 3.2 (macOS) calls an empty array unbound under `set -u`: count it apart.
runtimes=()
runtime_count=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --target) target="$2"; shift 2 ;;
        --out-bundle) out_bundle="$2"; shift 2 ;;
        --out-addons) out_addons="$2"; shift 2 ;;
        --arch) desktop_arch="$2"; shift 2 ;;
        --runtime) runtimes+=("$2"); runtime_count=$((runtime_count + 1)); shift 2 ;;
        --offline) offline=1; shift ;;
        --check) check=1; shift ;;
        -h|--help) sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        node -e 'const c=require("node:crypto"),f=require("node:fs");process.stdout.write(c.createHash("sha256").update(f.readFileSync(process.argv[1])).digest("hex"))' "$1"
    fi
}

if (( check )); then
    [[ -n "$out_bundle" ]] || { echo "--check requires --out-bundle <file>" >&2; exit 2; }
    [[ -f "$out_bundle" ]] || { echo "missing worklet bundle: $out_bundle (run scripts/build-p2p-worklet.sh)" >&2; exit 1; }
    for src in "$WORKLET_DIR"/src/*.cjs "$WORKLET_DIR/package.json" "$LOCKFILE" "$RUNTIME_MANIFEST"; do
        if [[ "$src" -nt "$out_bundle" ]]; then
            echo "stale worklet bundle: $out_bundle is older than $src" >&2
            exit 1
        fi
    done
    echo "p2p-worklet bundle is up to date: $out_bundle"
    exit 0
fi

[[ -n "$target" ]] || { echo "missing --target (android|ios|linux-jvm|desktop)" >&2; exit 2; }
[[ -n "$out_bundle" ]] || { echo "missing --out-bundle <file>" >&2; exit 2; }

command -v node >/dev/null 2>&1 || {
    echo "error: Node.js is required to build p2p-worklet (install Node.js 20+ and put it on PATH)" >&2
    exit 1
}
[[ -f "$LOCKFILE" ]] || {
    echo "error: missing $LOCKFILE" >&2
    exit 1
}

lock_hash="$(sha256_file "$LOCKFILE")"
have_hash=""
if [[ -f "$STAMP" ]]; then
    have_hash="$(cat "$STAMP" 2>/dev/null || true)"
fi

if [[ "$have_hash" != "$lock_hash" || ! -x "$WORKLET_DIR/node_modules/.bin/bare-pack" || ! -x "$WORKLET_DIR/node_modules/.bin/bare-link" ]]; then
    command -v npm >/dev/null 2>&1 || {
        echo "error: npm is required to install p2p-worklet dependencies" >&2
        exit 1
    }
    echo "==> p2p-worklet: npm ci$( (( offline )) && echo ' --offline')"
    npm_flags=(ci --no-audit --no-fund)
    (( offline )) && npm_flags+=(--offline)
    (cd "$WORKLET_DIR" && npm "${npm_flags[@]}")
    printf '%s\n' "$lock_hash" > "$STAMP"
fi

BARE_PACK="$WORKLET_DIR/node_modules/.bin/bare-pack"
BARE_LINK="$WORKLET_DIR/node_modules/.bin/bare-link"

# Return sorted, space-separated Mach-O architecture names reported by `lipo -archs`.
sorted_lipo_archs() {
    local raw
    raw="$(lipo -archs "$1" 2>/dev/null || true)"
    printf '%s\n' "$raw" | tr -s '[:space:]' '\n' | sed '/^$/d' | LC_ALL=C sort | tr '\n' ' ' | sed 's/ $//'
}

# Read a field from p2p-worklet/bare-runtime.json.
runtime_manifest_field() {
    node -e '
        const fs = require("node:fs");
        const m = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
        const parts = process.argv[2].split(".");
        let cur = m;
        for (const p of parts) cur = cur?.[p];
        if (typeof cur !== "string" || !cur) process.exit(1);
        process.stdout.write(cur);
    ' "$RUNTIME_MANIFEST" "$1"
}

# Locate or download + cryptographically verify the pinned darwin bare binary for one arch.
# Verifies both the package-lock.json SHA-512 tarball integrity and the bare-runtime.json SHA-256.
resolve_pinned_darwin_runtime() {
    local arch="$1"
    node -e '
        const crypto = require("node:crypto");
        const fs = require("node:fs");
        const os = require("node:os");
        const path = require("node:path");
        const { execFileSync } = require("node:child_process");

        const [workletDir, manifestPath, lockPath, arch, offlineFlag] = process.argv.slice(1);
        const offline = offlineFlag === "1";
        const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
        const entry = manifest.runtimes?.[arch];
        if (!entry) {
            console.error(`error: unsupported darwin runtime arch: ${arch}`);
            process.exit(1);
        }
        const lock = JSON.parse(fs.readFileSync(lockPath, "utf8"));
        const lockPkg = lock.packages?.[`node_modules/${entry.package}`];
        if (!lockPkg || lockPkg.version !== manifest.version) {
            console.error(`error: ${lockPath} does not pin ${entry.package}@${manifest.version}`);
            process.exit(1);
        }
        if (!lockPkg.resolved?.startsWith("https://registry.npmjs.org/") || !lockPkg.integrity?.startsWith("sha512-")) {
            console.error(`error: ${lockPath} entry for ${entry.package} is missing registry URL or sha512 integrity`);
            process.exit(1);
        }

        const sha256 = (p) => crypto.createHash("sha256").update(fs.readFileSync(p)).digest("hex");

        const installedBin = path.join(workletDir, "node_modules", entry.package, entry.bin);
        if (fs.existsSync(installedBin)) {
            const got = sha256(installedBin);
            if (got !== entry.sha256) {
                console.error(`error: ${installedBin} sha256 mismatch: got ${got}, expected ${entry.sha256}`);
                process.exit(1);
            }
            fs.chmodSync(installedBin, 0o755);
            process.stdout.write(installedBin);
            process.exit(0);
        }

        const cacheDir = path.join(workletDir, "node_modules", ".hermes-bare-runtime", arch);
        const cachedBin = path.join(cacheDir, "bare");
        if (fs.existsSync(cachedBin)) {
            const got = sha256(cachedBin);
            if (got === entry.sha256) {
                fs.chmodSync(cachedBin, 0o755);
                process.stdout.write(cachedBin);
                process.exit(0);
            }
            fs.rmSync(cachedBin, { force: true });
        }

        if (offline) {
            console.error(
                `error: pinned ${entry.package}@${manifest.version} is not cached for --offline.\n` +
                `  Run once without --offline to fetch and verify it, or pass --runtime <path> for ${arch}.`
            );
            process.exit(1);
        }

        (async () => {
            console.error(`==> fetching pinned ${entry.package}@${manifest.version} (${arch})`);
            const res = await fetch(lockPkg.resolved);
            if (!res.ok) {
                throw new Error(`HTTP ${res.status} fetching ${lockPkg.resolved}`);
            }
            const tgz = Buffer.from(await res.arrayBuffer());
            const actualIntegrity = "sha512-" + crypto.createHash("sha512").update(tgz).digest("base64");
            const expectedBuf = Buffer.from(lockPkg.integrity, "utf8");
            const actualBuf = Buffer.from(actualIntegrity, "utf8");
            if (expectedBuf.length !== actualBuf.length || !crypto.timingSafeEqual(expectedBuf, actualBuf)) {
                throw new Error(`tarball integrity mismatch for ${entry.package}@${manifest.version}: got ${actualIntegrity}, expected ${lockPkg.integrity}`);
            }
            const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "hermes-bare-rt-"));
            try {
                const tgzPath = path.join(tmp, "pkg.tgz");
                fs.writeFileSync(tgzPath, tgz);
                const member = `package/${entry.bin}`;
                execFileSync("tar", ["-xzf", tgzPath, "-C", tmp, member]);
                const extracted = path.join(tmp, member);
                const got = sha256(extracted);
                if (got !== entry.sha256) {
                    throw new Error(`extracted ${entry.package} binary sha256 mismatch: got ${got}, expected ${entry.sha256}`);
                }
                fs.mkdirSync(cacheDir, { recursive: true });
                const tmpDest = `${cachedBin}.tmp.${process.pid}`;
                fs.copyFileSync(extracted, tmpDest);
                fs.chmodSync(tmpDest, 0o755);
                fs.renameSync(tmpDest, cachedBin);
                process.stdout.write(cachedBin);
            } finally {
                fs.rmSync(tmp, { recursive: true, force: true });
            }
        })().catch((err) => {
            console.error(`error: failed to resolve ${entry.package}@${manifest.version}: ${err.message}`);
            process.exit(1);
        });
    ' "$WORKLET_DIR" "$RUNTIME_MANIFEST" "$LOCKFILE" "$arch" "$offline"
}

mkdir -p "$(dirname "$out_bundle")"

case "$target" in
    android)
        [[ -n "$out_addons" ]] || { echo "android target requires --out-addons <jniLibs dir>" >&2; exit 2; }
        echo "==> bare-pack (android-arm64 + android-x64, linked) -> $out_bundle"
        "$BARE_PACK" --linked --host android-arm64 --host android-x64 --out "$out_bundle" "$ENTRY"
        echo "==> bare-link (android-arm64 + android-x64) -> $out_addons"
        tmp_addons="$(mktemp -d)"
        trap 'rm -rf "$tmp_addons"' EXIT
        "$BARE_LINK" --host android-arm64 --host android-x64 --out "$tmp_addons" "$ENTRY"
        rm -rf "$out_addons"
        mkdir -p "$out_addons/arm64-v8a" "$out_addons/x86_64"
        # Map bare-link output layout (android-arm64 / android-x64 or arm64-v8a / x86_64) into Android jniLibs ABIs.
        if [[ -d "$tmp_addons/android-arm64" ]]; then
            cp -a "$tmp_addons/android-arm64"/*.so "$out_addons/arm64-v8a/" 2>/dev/null || true
        elif [[ -d "$tmp_addons/arm64-v8a" ]]; then
            cp -a "$tmp_addons/arm64-v8a"/*.so "$out_addons/arm64-v8a/" 2>/dev/null || true
        fi
        if [[ -d "$tmp_addons/android-x64" ]]; then
            cp -a "$tmp_addons/android-x64"/*.so "$out_addons/x86_64/" 2>/dev/null || true
        elif [[ -d "$tmp_addons/x86_64" ]]; then
            cp -a "$tmp_addons/x86_64"/*.so "$out_addons/x86_64/" 2>/dev/null || true
        fi
        arm_count="$(find "$out_addons/arm64-v8a" -maxdepth 1 -name '*.so' | wc -l | tr -d ' ')"
        x64_count="$(find "$out_addons/x86_64" -maxdepth 1 -name '*.so' | wc -l | tr -d ' ')"
        if [[ "$arm_count" -eq 0 || "$x64_count" -eq 0 ]]; then
            echo "error: bare-link produced empty Android ABI directory (arm64-v8a=$arm_count, x86_64=$x64_count)" >&2
            find "$tmp_addons" -maxdepth 3 >&2
            exit 1
        fi
        echo "==> linked Android addons: arm64-v8a=$arm_count, x86_64=$x64_count"
        ;;
    ios)
        [[ -n "$out_addons" ]] || { echo "ios target requires --out-addons <xcframeworks dir>" >&2; exit 2; }
        # Apple-silicon Simulators only: the iOS project excludes x86_64 for the Simulator.
        echo "==> bare-pack (ios-arm64 + ios-arm64-simulator, linked) -> $out_bundle"
        "$BARE_PACK" --linked --host ios-arm64 --host ios-arm64-simulator --out "$out_bundle" "$ENTRY"
        echo "==> bare-link (ios-arm64 + ios-arm64-simulator) -> $out_addons"
        rm -rf "$out_addons"
        mkdir -p "$out_addons"
        # Device and Simulator slices of one addon go into one .xcframework; Xcode signs the slice
        # it embeds (scripts/embed-ios-p2p-worklet.sh), so nothing is signed here.
        "$BARE_LINK" --host ios-arm64 --host ios-arm64-simulator --out "$out_addons" "$ENTRY"
        xcfw_count="$(find "$out_addons" -maxdepth 1 -name '*.xcframework' -type d | wc -l | tr -d ' ')"
        if [[ "$xcfw_count" -eq 0 ]]; then
            echo "error: bare-link produced no iOS .xcframework directories under $out_addons" >&2
            find "$out_addons" -maxdepth 3 >&2
            exit 1
        fi
        echo "==> linked iOS addon xcframeworks: $xcfw_count"
        ;;
    linux-jvm)
        if [[ -n "$out_addons" ]]; then
            echo "==> bare-pack (linux-x64, linked) -> $out_bundle"
            "$BARE_PACK" --linked --host linux-x64 --out "$out_bundle" "$ENTRY"
            echo "==> bare-link (linux-x64) -> $out_addons"
            rm -rf "$out_addons"
            mkdir -p "$out_addons"
            "$BARE_LINK" --host linux-x64 --out "$out_addons" "$ENTRY"
            so_count="$(find "$out_addons" -maxdepth 3 -name '*.so*' | wc -l | tr -d ' ')"
            if [[ "$so_count" -eq 0 ]]; then
                echo "error: bare-link produced no linux-x64 .so files under $out_addons" >&2
                find "$out_addons" -maxdepth 3 >&2
                exit 1
            fi
        else
            echo "==> bare-pack (linux-x64, embedded prebuilds) -> $out_bundle"
            "$BARE_PACK" --host linux-x64 --out "$out_bundle" "$ENTRY"
        fi
        ;;
    desktop)
        # The desktop app runs the worklet as a child process with the bare CLI, which loads
        # addons from files by path. So the stdio entry is packed with its darwin addons written
        # beside the bundle (node_modules/<addon>/prebuilds/darwin-*/) instead of linked:
        # linked frameworks need the embedding app's dyld search path, which a standalone bare
        # does not have.
        case "$desktop_arch" in
            universal)     pack_hosts=(darwin-arm64 darwin-x64) ;;
            darwin-arm64)  pack_hosts=(darwin-arm64) ;;
            darwin-x64)    pack_hosts=(darwin-x64) ;;
            *) echo "error: unknown --arch $desktop_arch (expected universal, darwin-arm64, or darwin-x64)" >&2; exit 2 ;;
        esac
        [[ -f "$RUNTIME_MANIFEST" ]] || { echo "error: missing $RUNTIME_MANIFEST" >&2; exit 1; }
        [[ -f "$WORKLET_DIR/node_modules/bare-pipe/package.json" ]] || {
            echo "error: index-stdio.cjs reads its stdio with bare-pipe, which is not installed." >&2
            echo "  Run (cd p2p-worklet && npm ci) and try again." >&2
            exit 1
        }
        expected_version="$(runtime_manifest_field "version")"
        expected_arm64_sha="$(runtime_manifest_field "runtimes.darwin-arm64.sha256")"
        expected_x64_sha="$(runtime_manifest_field "runtimes.darwin-x64.sha256")"

        arm64_runtime=""
        x64_runtime=""
        universal_runtime=""
        tmp_thin=""
        trap 'if [[ -n "${tmp_thin:-}" ]]; then rm -rf "$tmp_thin"; fi' EXIT

        if (( runtime_count == 0 )); then
            for host in "${pack_hosts[@]}"; do
                resolved_rt="$(resolve_pinned_darwin_runtime "$host")"
                if [[ "$host" == "darwin-arm64" ]]; then
                    arm64_runtime="$resolved_rt"
                else
                    x64_runtime="$resolved_rt"
                fi
            done
        else
            for runtime in "${runtimes[@]}"; do
                [[ -f "$runtime" && -x "$runtime" ]] || { echo "error: not an executable: $runtime" >&2; exit 1; }
                got_sha="$(sha256_file "$runtime")"
                if [[ "$got_sha" == "$expected_arm64_sha" ]]; then
                    arm64_runtime="$runtime"
                elif [[ "$got_sha" == "$expected_x64_sha" ]]; then
                    x64_runtime="$runtime"
                elif command -v lipo >/dev/null 2>&1 && [[ "$(sorted_lipo_archs "$runtime")" == "arm64 x86_64" ]]; then
                    # Verify every slice of a supplied 2-slice universal binary against bare-runtime.json.
                    [[ -n "$tmp_thin" ]] || tmp_thin="$(mktemp -d)"
                    rm -f "$tmp_thin/arm64" "$tmp_thin/x64"
                    lipo -thin arm64 "$runtime" -output "$tmp_thin/arm64"
                    lipo -thin x86_64 "$runtime" -output "$tmp_thin/x64"
                    thin_arm_sha="$(sha256_file "$tmp_thin/arm64")"
                    thin_x64_sha="$(sha256_file "$tmp_thin/x64")"
                    if [[ "$thin_arm_sha" != "$expected_arm64_sha" || "$thin_x64_sha" != "$expected_x64_sha" ]]; then
                        echo "error: universal --runtime $runtime slices do not match pinned bare $expected_version checksums in $RUNTIME_MANIFEST" >&2
                        exit 1
                    fi
                    universal_runtime="$runtime"
                    [[ -n "$arm64_runtime" ]] || arm64_runtime="$tmp_thin/arm64"
                    [[ -n "$x64_runtime" ]] || x64_runtime="$tmp_thin/x64"
                else
                    echo "error: --runtime $runtime (sha256=$got_sha) does not match pinned bare $expected_version in $RUNTIME_MANIFEST" >&2
                    exit 1
                fi
            done
        fi

        out_dir="$(dirname "$out_bundle")"
        rm -rf "$out_bundle" "$out_dir/node_modules" "$out_dir/bare"
        mkdir -p "$out_dir"

        pack_args=(--offload-addons --base "$WORKLET_DIR" --out "$out_bundle")
        for host in "${pack_hosts[@]}"; do
            pack_args+=(--host "$host")
        done
        echo "==> bare-pack (${pack_hosts[*]}, addons beside it) -> $out_bundle"
        "$BARE_PACK" "${pack_args[@]}" "$STDIO_ENTRY"
        for host in "${pack_hosts[@]}"; do
            addon_count=0
            if [[ -d "$out_dir/node_modules" ]]; then
                addon_count="$(find "$out_dir/node_modules" -path "*/prebuilds/$host/*" -name '*.bare' | wc -l | tr -d ' ')"
            fi
            if [[ "$addon_count" -eq 0 ]]; then
                echo "error: bare-pack wrote no $host addons beside $out_bundle" >&2
                find "$out_dir" -maxdepth 6 >&2
                exit 1
            fi
            echo "==> $host addons: $addon_count"
        done

        case "$desktop_arch" in
            universal)
                if [[ -n "$universal_runtime" ]]; then
                    echo "==> verified universal runtime $universal_runtime -> $out_dir/bare"
                    cp "$universal_runtime" "$out_dir/bare"
                else
                    if [[ -z "$arm64_runtime" || -z "$x64_runtime" ]]; then
                        echo "error: --arch universal requires both darwin-arm64 and darwin-x64 runtimes (or pass --arch darwin-arm64|darwin-x64)" >&2
                        exit 1
                    fi
                    command -v lipo >/dev/null 2>&1 || {
                        echo "error: merging darwin-arm64 + darwin-x64 into a universal bare binary requires lipo on macOS (or pass --arch darwin-arm64|darwin-x64)" >&2
                        exit 1
                    }
                    echo "==> lipo (verified bare $expected_version: arm64 + x86_64) -> $out_dir/bare"
                    lipo -create -output "$out_dir/bare" "$arm64_runtime" "$x64_runtime"
                fi
                ;;
            darwin-arm64)
                [[ -n "$arm64_runtime" ]] || { echo "error: missing verified darwin-arm64 runtime" >&2; exit 1; }
                echo "==> verified runtime (bare $expected_version, darwin-arm64) -> $out_dir/bare"
                cp "$arm64_runtime" "$out_dir/bare"
                ;;
            darwin-x64)
                [[ -n "$x64_runtime" ]] || { echo "error: missing verified darwin-x64 runtime" >&2; exit 1; }
                echo "==> verified runtime (bare $expected_version, darwin-x64) -> $out_dir/bare"
                cp "$x64_runtime" "$out_dir/bare"
                ;;
        esac
        chmod 755 "$out_dir/bare"

        if [[ "$(uname -s)" == Darwin ]]; then
            actual_archs="$(sorted_lipo_archs "$out_dir/bare")"
            case "$desktop_arch" in
                universal)
                    if [[ "$actual_archs" != "arm64 x86_64" ]]; then
                        echo "error: $out_dir/bare architectures '$actual_archs' must equal 'arm64 x86_64'" >&2
                        exit 1
                    fi
                    ;;
                darwin-arm64)
                    [[ "$actual_archs" == "arm64" ]] || { echo "error: $out_dir/bare expected single arm64 slice, got '$actual_archs'" >&2; exit 1; }
                    ;;
                darwin-x64)
                    [[ "$actual_archs" == "x86_64" ]] || { echo "error: $out_dir/bare expected single x86_64 slice, got '$actual_archs'" >&2; exit 1; }
                    ;;
            esac
            host_arch="$(uname -m)"
            can_exec_bare=0
            case "$desktop_arch" in
                universal) can_exec_bare=1 ;;
                darwin-arm64) [[ "$host_arch" == "arm64" ]] && can_exec_bare=1 ;;
                darwin-x64) [[ "$host_arch" == "x86_64" ]] && can_exec_bare=1 ;;
            esac
            if (( can_exec_bare )); then
                actual_version="$("$out_dir/bare" --version | tr -d '\r\n')"
                if [[ "${actual_version#v}" != "${expected_version#v}" ]]; then
                    echo "error: $out_dir/bare reports version '$actual_version', expected 'v$expected_version'" >&2
                    exit 1
                fi
                # With nothing on stdin the worklet says ready and stops: bare ran the bundle and
                # loaded its addons.
                smoke="$(set +o pipefail; printf '' | "$out_dir/bare" "$out_bundle" 2>&1 | LC_ALL=C tr -d '\000')" || true
                if [[ "$smoke" != *'"op":"ready"'* ]]; then
                    echo "error: $out_dir/bare did not start the worklet:" >&2
                    printf '%s\n' "$smoke" >&2
                    exit 1
                fi
                echo "==> smoke: verified bare $actual_version ($actual_archs) starts the worklet"
            else
                echo "==> verified bare slices ($actual_archs); skipping execution smoke on $host_arch host"
            fi
        fi
        ;;
    *)
        echo "unknown target: $target (expected android, ios, linux-jvm, or desktop)" >&2
        exit 2
        ;;
esac

[[ -s "$out_bundle" ]] || { echo "error: bare-pack produced an empty bundle at $out_bundle" >&2; exit 1; }
echo "==> built $out_bundle ($(wc -c < "$out_bundle" | tr -d ' ') bytes)"
