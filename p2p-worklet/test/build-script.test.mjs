// Isolated offline tests for `scripts/build-p2p-worklet.sh --target desktop` runtime verification,
// multi-slice universal rejection, temp-dir cleanup on `lipo -thin` error, single-arch extraction
// from universal `--runtime`, and macOS cross-arch smoke gating.
//
// Runs entirely inside a disposable temp directory and never writes to the git worktree.

import test from 'node:test'
import assert from 'node:assert/strict'
import crypto from 'node:crypto'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const REPO_ROOT = path.resolve(__dirname, '../..')
const REAL_BUILD_SCRIPT = path.join(REPO_ROOT, 'scripts/build-p2p-worklet.sh')

function sha256File (filePath) {
  return crypto.createHash('sha256').update(fs.readFileSync(filePath)).digest('hex')
}

function makeSandbox (t, { unameS = 'Linux', unameM = 'x86_64', failLipoThin = false } = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-build-script-test-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))

  const scriptsDir = path.join(root, 'scripts')
  const workletDir = path.join(root, 'p2p-worklet')
  const binDir = path.join(root, 'bin')
  const rtDir = path.join(root, 'runtimes')
  const subTmpDir = path.join(root, 'tmp')
  fs.mkdirSync(scriptsDir, { recursive: true })
  fs.mkdirSync(path.join(workletDir, 'src'), { recursive: true })
  fs.mkdirSync(path.join(workletDir, 'node_modules/.bin'), { recursive: true })
  fs.mkdirSync(path.join(workletDir, 'node_modules/bare-pipe'), { recursive: true })
  fs.mkdirSync(binDir, { recursive: true })
  fs.mkdirSync(rtDir, { recursive: true })
  fs.mkdirSync(subTmpDir, { recursive: true })

  const scriptCopy = path.join(scriptsDir, 'build-p2p-worklet.sh')
  fs.copyFileSync(REAL_BUILD_SCRIPT, scriptCopy)
  fs.chmodSync(scriptCopy, 0o755)

  // Minimal worklet files so the script skips `npm ci`.
  fs.writeFileSync(path.join(workletDir, 'src/index-stdio.cjs'), '// stub\n')
  fs.writeFileSync(path.join(workletDir, 'package.json'), '{"name":"stub"}\n')
  fs.writeFileSync(path.join(workletDir, 'node_modules/bare-pipe/package.json'), '{"name":"bare-pipe"}\n')
  const lockPath = path.join(workletDir, 'package-lock.json')
  fs.writeFileSync(lockPath, '{"lockfileVersion":3,"packages":{}}\n')
  fs.writeFileSync(path.join(workletDir, 'node_modules/.hermes-lock.sha256'), sha256File(lockPath) + '\n')

  // Fake bare-pack that creates the bundle + prebuilt `.bare` placeholders for each `--host`.
  const fakeBarePack = path.join(workletDir, 'node_modules/.bin/bare-pack')
  fs.writeFileSync(
    fakeBarePack,
    `#!/usr/bin/env bash
set -euo pipefail
out=""
hosts=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --out) out="$2"; shift 2 ;;
    --host) hosts+=("$2"); shift 2 ;;
    --base) shift 2 ;;
    --offload-addons|--linked) shift ;;
    *) shift ;;
  esac
done
out_dir="$(dirname "$out")"
mkdir -p "$out_dir"
printf 'bundle-bytes\n' > "$out"
for h in "\${hosts[@]}"; do
  mkdir -p "$out_dir/node_modules/fake-addon/prebuilds/$h"
  printf 'addon' > "$out_dir/node_modules/fake-addon/prebuilds/$h/fake.bare"
done
`,
    { mode: 0o755 }
  )
  const fakeBareLink = path.join(workletDir, 'node_modules/.bin/bare-link')
  fs.writeFileSync(fakeBareLink, '#!/usr/bin/env bash\nexit 0\n', { mode: 0o755 })

  // Fake thin runtimes (tagged by a comment line so fake `lipo -archs` identifies slices).
  const arm64Bin = path.join(rtDir, 'bare-arm64')
  const x64Bin = path.join(rtDir, 'bare-x64')
  const universal2Bin = path.join(rtDir, 'bare-universal-2')
  const universal3Bin = path.join(rtDir, 'bare-universal-3')
  const makeFakeBare = (tag, execFail = false) => `#!/usr/bin/env bash
# ARCHS:${tag}
if ${execFail ? 'true' : 'false'}; then
  echo "Bad CPU type in executable" >&2
  exit 126
fi
if [[ "\${1:-}" == "--version" ]]; then
  echo "v1.40.0"
  exit 0
fi
printf '{"op":"ready","proto":1}\\n'
`
  fs.writeFileSync(arm64Bin, makeFakeBare('arm64', unameS === 'Darwin' && unameM !== 'arm64'), { mode: 0o755 })
  fs.writeFileSync(x64Bin, makeFakeBare('x86_64', unameS === 'Darwin' && unameM !== 'x86_64'), { mode: 0o755 })
  fs.writeFileSync(universal2Bin, makeFakeBare('x86_64 arm64', false), { mode: 0o755 })
  fs.writeFileSync(universal3Bin, makeFakeBare('arm64 x86_64 arm64e', false), { mode: 0o755 })

  fs.writeFileSync(
    path.join(workletDir, 'bare-runtime.json'),
    JSON.stringify({
      version: '1.40.0',
      runtimes: {
        'darwin-arm64': { package: 'bare-runtime-darwin-arm64', bin: 'bin/bare', sha256: sha256File(arm64Bin) },
        'darwin-x64': { package: 'bare-runtime-darwin-x64', bin: 'bin/bare', sha256: sha256File(x64Bin) }
      }
    }, null, 2) + '\n'
  )

  // Fake `lipo` supporting `-archs`, `-thin`, and `-create`.
  fs.writeFileSync(
    path.join(binDir, 'lipo'),
    `#!/usr/bin/env bash
set -euo pipefail
case "$1" in
  -archs)
    sed -n 's/^# ARCHS://p' "$2" | head -n 1
    ;;
  -thin)
    arch="$2"
    out="$5"
    if [[ "${failLipoThin ? '1' : '0'}" == "1" ]]; then
      echo "simulated lipo -thin failure" >&2
      exit 1
    fi
    if [[ "$arch" == "arm64" ]]; then
      cp ${JSON.stringify(arm64Bin)} "$out"
    elif [[ "$arch" == "x86_64" ]]; then
      cp ${JSON.stringify(x64Bin)} "$out"
    else
      exit 1
    fi
    ;;
  -create)
    out=""
    shift
    while [[ $# -gt 0 ]]; do
      if [[ "$1" == "-output" ]]; then out="$2"; shift 2; else shift; fi
    done
    cp ${JSON.stringify(universal2Bin)} "$out"
    ;;
  *)
    exit 1
    ;;
esac
`,
    { mode: 0o755 }
  )

  // Fake `uname` to exercise Darwin host-arch branching on Linux.
  fs.writeFileSync(
    path.join(binDir, 'uname'),
    `#!/usr/bin/env bash
if [[ "\${1:-}" == "-s" ]]; then echo ${JSON.stringify(unameS)}; exit 0; fi
if [[ "\${1:-}" == "-m" ]]; then echo ${JSON.stringify(unameM)}; exit 0; fi
echo ${JSON.stringify(unameS)}
`,
    { mode: 0o755 }
  )

  const run = (args) => spawnSync('bash', [scriptCopy, ...args], {
    encoding: 'utf8',
    env: {
      PATH: `${binDir}:${process.env.PATH || '/usr/local/bin:/usr/bin:/bin'}`,
      TMPDIR: subTmpDir
    }
  })

  return {
    root,
    subTmpDir,
    arm64Bin,
    x64Bin,
    universal2Bin,
    universal3Bin,
    run
  }
}

test('build-p2p-worklet.sh: rejects 3-slice universal --runtime with extra unverified slice', (t) => {
  const sb = makeSandbox(t)
  const outBundle = path.join(sb.root, 'out/p2p-worklet.bundle')
  const res = sb.run(['--target', 'desktop', '--offline', '--arch', 'universal', '--runtime', sb.universal3Bin, '--out-bundle', outBundle])
  assert.notEqual(res.status, 0, '3-slice universal runtime must be rejected')
  assert.match(res.stderr, /does not match pinned bare 1\.40\.0/)
})

test('build-p2p-worklet.sh: accepts strictly 2-slice universal --runtime for universal, darwin-arm64, and darwin-x64', (t) => {
  const sb = makeSandbox(t)

  for (const [arch, expectedSrc] of [
    ['universal', sb.universal2Bin],
    ['darwin-arm64', sb.arm64Bin],
    ['darwin-x64', sb.x64Bin]
  ]) {
    const outBundle = path.join(sb.root, `out-${arch}/p2p-worklet.bundle`)
    const res = sb.run(['--target', 'desktop', '--offline', '--arch', arch, '--runtime', sb.universal2Bin, '--out-bundle', outBundle])
    assert.equal(res.status, 0, `expected ${arch} build to succeed; stderr:\n${res.stderr}\nstdout:\n${res.stdout}`)
    const outBare = path.join(path.dirname(outBundle), 'bare')
    assert.equal(sha256File(outBare), sha256File(expectedSrc), `${arch} output bare must match verified ${arch} binary`)
  }
  assert.deepEqual(fs.readdirSync(sb.subTmpDir), [], 'EXIT trap must clean up tmp_thin directories')
})

test('build-p2p-worklet.sh: cleans up tmp_thin directory when lipo -thin fails', (t) => {
  const sb = makeSandbox(t, { failLipoThin: true })
  const outBundle = path.join(sb.root, 'out-fail/p2p-worklet.bundle')
  const res = sb.run(['--target', 'desktop', '--offline', '--arch', 'universal', '--runtime', sb.universal2Bin, '--out-bundle', outBundle])
  assert.notEqual(res.status, 0)
  assert.deepEqual(fs.readdirSync(sb.subTmpDir), [], 'tmp_thin must not leak when lipo -thin fails')
})

test('build-p2p-worklet.sh: Darwin smoke runs on matching/universal arch and skips cross-arch execution', (t) => {
  const sb = makeSandbox(t, { unameS: 'Darwin', unameM: 'x86_64' })

  // Cross-arch (darwin-arm64 on x86_64 host): arm64 binary would exit 126 if executed; script must skip exec smoke.
  const crossBundle = path.join(sb.root, 'out-cross/p2p-worklet.bundle')
  const crossRes = sb.run(['--target', 'desktop', '--offline', '--arch', 'darwin-arm64', '--runtime', sb.arm64Bin, '--out-bundle', crossBundle])
  assert.equal(crossRes.status, 0, `cross-arch build should succeed without executing opposite-arch bare; stderr:\n${crossRes.stderr}`)
  assert.match(crossRes.stdout, /skipping execution smoke on x86_64 host/)

  // Matching arch (darwin-x64 on x86_64 host): must run version + worklet smoke.
  const nativeBundle = path.join(sb.root, 'out-native/p2p-worklet.bundle')
  const nativeRes = sb.run(['--target', 'desktop', '--offline', '--arch', 'darwin-x64', '--runtime', sb.x64Bin, '--out-bundle', nativeBundle])
  assert.equal(nativeRes.status, 0, `native-arch build should succeed; stderr:\n${nativeRes.stderr}`)
  assert.match(nativeRes.stdout, /smoke: verified bare v1\.40\.0 \(x86_64\) starts the worklet/)

  // Universal on x86_64 host: must verify exact "arm64 x86_64" slices and run smoke.
  const univBundle = path.join(sb.root, 'out-univ/p2p-worklet.bundle')
  const univRes = sb.run(['--target', 'desktop', '--offline', '--arch', 'universal', '--runtime', sb.universal2Bin, '--out-bundle', univBundle])
  assert.equal(univRes.status, 0, `universal build should succeed; stderr:\n${univRes.stderr}`)
  assert.match(univRes.stdout, /smoke: verified bare v1\.40\.0 \(arm64 x86_64\) starts the worklet/)
})
