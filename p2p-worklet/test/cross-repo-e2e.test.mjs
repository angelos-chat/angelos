// Cross-repo end-to-end test:
//   - Preferred (`HERMES_P2P_REPO`): standalone `hermes-p2p` checkout. Mints server key + invite
//     via `bin/hermes-p2p --state <tmp> key|invite --json` (or `node src/cli.mjs` on non-POSIX;
//     no Python), launches real `src/ticket-relay.mjs` + `src/server.mjs` on a local loopback
//     HyperDHT testnet in a disposable temp dir, redeems via the real Rust core + worklet, then
//     runs REST + WS through worklet -> real sidecar -> ticket-relay -> fake local gateway.
//   - Deprecated fallback (`HERMES_REPO`): legacy `hermes` checkout (`lib/p2p.py` +
//     `p2p-sidecar/server.mjs`, supporting both the `ticket-relay.mjs` and pre-relay contracts).
//
// Treats target checkouts strictly READ-ONLY. Any explicitly set `HERMES_P2P_REPO` or
// `HERMES_REPO` (even empty or whitespace-only) MUST resolve to a valid checkout or the test
// FAILS (never skips, never falls back). Skips cleanly only when both variables are absent.

import test from 'node:test'
import assert from 'node:assert/strict'
import crypto from 'node:crypto'
import fs from 'node:fs'
import http from 'node:http'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { spawn, spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { Duplex } from 'node:stream'
import DHT from 'hyperdht'
import createTestnet from 'hyperdht/testnet.js'
import b4a from 'b4a'

import {
  FrameDecoder,
  FrameType,
  WINDOW_REFILL_THRESHOLD,
  encodeControl,
  encodeEof,
  encodeFrame,
  encodeReset,
  encodeWindowUpdate
} from '../src/protocol.cjs'
import { createWorkletHost } from '../src/worklet-core.cjs'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const REPO_ROOT = path.resolve(__dirname, '../..')
const INVITE_SALT = Buffer.from('hermes-p2p-invite-v1', 'ascii')
const INVITE_PREFIX = 'hermes-p2p-v1:'

function isFile (p) {
  try { return fs.statSync(p).isFile() } catch { return false }
}

function isDir (p) {
  try { return fs.statSync(p).isDirectory() } catch { return false }
}

function detectStandaloneHermesP2p (repoDir) {
  if (!isDir(repoDir)) {
    return { ok: false, reason: `HERMES_P2P_REPO directory not found: ${repoDir}` }
  }
  const srvPath = path.join(repoDir, 'src/server.mjs')
  const relayPath = path.join(repoDir, 'src/ticket-relay.mjs')
  const cliPath = path.join(repoDir, 'src/cli.mjs')
  const invitePath = path.join(repoDir, 'src/invite.mjs')
  const binPath = path.join(repoDir, 'bin/hermes-p2p')
  const vectorsPath = path.join(repoDir, 'test/p2p-invite-vectors.json')
  const nmPath = path.join(repoDir, 'node_modules')

  const missing = []
  if (!isFile(srvPath)) missing.push('src/server.mjs')
  if (!isFile(relayPath)) missing.push('src/ticket-relay.mjs')
  if (!isFile(cliPath)) missing.push('src/cli.mjs')
  if (!isFile(invitePath)) missing.push('src/invite.mjs')
  if (!isFile(binPath)) missing.push('bin/hermes-p2p')
  if (!isFile(vectorsPath)) missing.push('test/p2p-invite-vectors.json')
  if (!isDir(nmPath)) missing.push('node_modules/')
  if (missing.length > 0) {
    return {
      ok: false,
      reason: `HERMES_P2P_REPO (${repoDir}) does not have a valid standalone hermes-p2p layout (missing: ${missing.join(', ')})`
    }
  }
  return {
    ok: true,
    mode: 'standalone',
    repoDir,
    srvPath,
    relayPath,
    cliPath,
    binPath,
    vectorsPath,
    usesTicketSock: true
  }
}

function detectHermesInviteSupport (repoDir) {
  if (!isDir(repoDir)) {
    return { ok: false, reason: `HERMES_REPO directory not found: ${repoDir}` }
  }
  const pyPath = path.join(repoDir, 'lib/p2p.py')
  const srvPath = path.join(repoDir, 'p2p-sidecar/server.mjs')
  const nmPath = path.join(repoDir, 'p2p-sidecar/node_modules')
  if (!isFile(pyPath) || !isFile(srvPath)) {
    return { ok: false, reason: `hermes checkout not found at ${repoDir} (expected lib/p2p.py and p2p-sidecar/server.mjs)` }
  }
  const pySrc = fs.readFileSync(pyPath, 'utf8')
  const srvSrc = fs.readFileSync(srvPath, 'utf8')
  // Check for invite support in both lib/p2p.py and p2p-sidecar/server.mjs (or sibling invite.mjs).
  const pyHasInvite = /hermes-p2p-v1:/.test(pySrc) && /create_invite|invite/.test(pySrc)
  const inviteMjsPath = path.join(repoDir, 'p2p-sidecar/invite.mjs')
  const srvHasInvite = /redeemed/.test(srvSrc) || isFile(inviteMjsPath)
  if (!pyHasInvite || !srvHasInvite) {
    return { ok: false, reason: `invite feature is not yet present in ${repoDir}` }
  }
  if (!isDir(nmPath)) {
    return { ok: false, reason: `p2p-sidecar/node_modules is not installed in ${repoDir}` }
  }
  const usesTicketSock = /--ticket-sock|HERMES_P2P_TICKET_SOCK/.test(srvSrc)
  const relayPath = path.join(repoDir, 'p2p-sidecar/ticket-relay.mjs')
  return {
    ok: true,
    mode: 'legacy',
    repoDir,
    pyPath,
    srvPath,
    usesTicketSock,
    relayPath: isFile(relayPath) ? relayPath : null
  }
}

function hasEnv (env, name) {
  return Object.prototype.hasOwnProperty.call(env, name) && env[name] !== undefined
}

function resolveCrossRepoTarget (env = process.env) {
  if (hasEnv(env, 'HERMES_P2P_REPO')) {
    const p2pRepo = String(env.HERMES_P2P_REPO).trim()
    if (!p2pRepo) {
      return {
        action: 'fail',
        reason: 'HERMES_P2P_REPO is set but empty/whitespace-only (unset it to skip cross-repo e2e)'
      }
    }
    const standalone = detectStandaloneHermesP2p(p2pRepo)
    if (!standalone.ok) {
      return { action: 'fail', reason: standalone.reason }
    }
    return { action: 'run', target: standalone }
  }

  if (hasEnv(env, 'HERMES_REPO')) {
    const legacyRepo = String(env.HERMES_REPO).trim()
    if (!legacyRepo) {
      return {
        action: 'fail',
        reason: 'HERMES_REPO is set but empty/whitespace-only (unset it to skip cross-repo e2e)'
      }
    }
    const legacy = detectHermesInviteSupport(legacyRepo)
    if (!legacy.ok) {
      return {
        action: 'fail',
        reason: `${legacy.reason} (HERMES_REPO is deprecated; set HERMES_P2P_REPO=/path/to/hermes-p2p for standalone hermes-p2p, or unset both to skip)`
      }
    }
    return { action: 'run', target: legacy }
  }

  return {
    action: 'skip',
    reason: 'neither HERMES_P2P_REPO nor HERMES_REPO is set (set HERMES_P2P_REPO=/path/to/hermes-p2p to run cross-repo e2e)'
  }
}

function makeDuplexPair () {
  let a, b
  a = new Duplex({
    read () {},
    write (chunk, _enc, cb) { b.push(chunk); cb() },
    final (cb) { b.push(null); cb() }
  })
  b = new Duplex({
    read () {},
    write (chunk, _enc, cb) { a.push(chunk); cb() },
    final (cb) { a.push(null); cb() }
  })
  return [a, b]
}

function parseInviteCode (code) {
  const cleaned = code.replace(/[\t\n\v\f\r ]+/g, '')
  assert.ok(cleaned.startsWith(INVITE_PREFIX), 'invite prefix')
  const rest = cleaned.slice(INVITE_PREFIX.length)
  const dot = rest.lastIndexOf('.')
  const body = rest.slice(0, dot)
  const payload = JSON.parse(Buffer.from(body, 'base64url').toString('utf8'))
  const t = Buffer.from(payload.t, 'base64url')
  const listenerSeed = Buffer.from(crypto.hkdfSync('sha256', t, INVITE_SALT, Buffer.from('keypair', 'ascii'), 32))
  const listenerKey = b4a.toString(DHT.keyPair(listenerSeed).publicKey, 'hex')
  const auth = Buffer.from(crypto.hkdfSync('sha256', t, INVITE_SALT, Buffer.from('auth', 'ascii'), 32))
  return {
    serverKey: payload.s,
    listenerKey,
    authB64u: auth.toString('base64url'),
    bootstrap: payload.b || null
  }
}

function assertNotRootForStandalone (geteuid = process.geteuid) {
  if (typeof geteuid === 'function' && geteuid() === 0) {
    assert.fail(
      'standalone HERMES_P2P_REPO cross-repo e2e cannot run as root (euid 0): ' +
      'hermes-p2p key/invite/list attempt a privilege drop that requires a root-owned instance ' +
      'config, which is incompatible with this test\'s empty disposable HERMES_P2P_CONFIG_DIR. ' +
      'Run the test suite as a non-root user.'
    )
  }
}

function mintLegacyInvite (repoDir, stateDir, bsSpec, fakeHomeDir) {
  const pyScript = `
import json, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import p2p
state = Path(sys.argv[2])
bs = [sys.argv[3]]
pub, _ = p2p.create_or_read_key(state)
if hasattr(p2p, 'create_invite'):
    try:
        res = p2p.create_invite(state, label='E2E-Device', ttl_secs=300, name_hint='E2EBox', bootstrap=bs)
    except TypeError:
        res = p2p.create_invite(state, label='E2E-Device', ttl_seconds=300, name='E2EBox', bootstrap=bs)
    code = res['code'] if isinstance(res, dict) else res
else:
    raise RuntimeError('create_invite not found')
print(json.dumps({'pub': pub, 'code': code}))
`
  const pyOut = spawnSync('python3', ['-B', '-c', pyScript, path.join(repoDir, 'lib'), stateDir, bsSpec], {
    encoding: 'utf8',
    env: { PATH: process.env.PATH || '/usr/bin:/bin', HOME: fakeHomeDir, PYTHONDONTWRITEBYTECODE: '1' }
  })
  assert.equal(
    pyOut.status,
    0,
    `legacy HERMES_REPO lib/p2p.py create_invite failed (status=${pyOut.status}, err=${pyOut.error?.message || 'none'}):\nstdout=${pyOut.stdout}\nstderr=${pyOut.stderr}`
  )
  const parsedPy = JSON.parse(pyOut.stdout.trim())
  return { mintedServerKey: parsedPy.pub, code: parsedPy.code }
}

test('cross-repo target resolution: explicit env vars never skip or fall back; skip only when absent', () => {
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-native-p2p-resolve-'))
  try {
    // 1. Neither variable present -> skip.
    assert.equal(resolveCrossRepoTarget({}).action, 'skip')
    assert.equal(resolveCrossRepoTarget({ HERMES_P2P_REPO: undefined, HERMES_REPO: undefined }).action, 'skip')

    // 2. Explicitly present empty/whitespace-only HERMES_P2P_REPO or HERMES_REPO -> MUST fail (never skip).
    assert.equal(resolveCrossRepoTarget({ HERMES_P2P_REPO: '' }).action, 'fail')
    assert.equal(resolveCrossRepoTarget({ HERMES_P2P_REPO: '   ' }).action, 'fail')
    assert.equal(resolveCrossRepoTarget({ HERMES_REPO: '' }).action, 'fail')
    assert.equal(resolveCrossRepoTarget({ HERMES_REPO: '   ' }).action, 'fail')
    assert.equal(resolveCrossRepoTarget({ HERMES_P2P_REPO: '   ', HERMES_REPO: '' }).action, 'fail')

    // 3. Explicitly set invalid HERMES_P2P_REPO -> MUST fail (never skip).
    const missingRes = resolveCrossRepoTarget({ HERMES_P2P_REPO: path.join(scratch, 'does-not-exist') })
    assert.equal(missingRes.action, 'fail')

    const emptyDir = path.join(scratch, 'empty')
    fs.mkdirSync(emptyDir)
    assert.equal(resolveCrossRepoTarget({ HERMES_P2P_REPO: emptyDir }).action, 'fail')

    // 4. Valid standalone layout detected by files.
    const standaloneDir = path.join(scratch, 'standalone')
    fs.mkdirSync(path.join(standaloneDir, 'src'), { recursive: true })
    fs.mkdirSync(path.join(standaloneDir, 'bin'), { recursive: true })
    fs.mkdirSync(path.join(standaloneDir, 'test'), { recursive: true })
    fs.mkdirSync(path.join(standaloneDir, 'node_modules'), { recursive: true })
    fs.writeFileSync(path.join(standaloneDir, 'src/server.mjs'), '// server\n')
    fs.writeFileSync(path.join(standaloneDir, 'src/ticket-relay.mjs'), '// relay\n')
    fs.writeFileSync(path.join(standaloneDir, 'src/cli.mjs'), '// cli\n')
    fs.writeFileSync(path.join(standaloneDir, 'src/invite.mjs'), '// invite\n')
    fs.writeFileSync(path.join(standaloneDir, 'bin/hermes-p2p'), '#!/bin/sh\n')
    fs.writeFileSync(path.join(standaloneDir, 'test/p2p-invite-vectors.json'), '{}\n')

    const standaloneRes = resolveCrossRepoTarget({ HERMES_P2P_REPO: standaloneDir })
    assert.equal(standaloneRes.action, 'run')
    assert.equal(standaloneRes.target.mode, 'standalone')
    assert.equal(standaloneRes.target.usesTicketSock, true)

    // 5. Explicitly set invalid HERMES_REPO -> MUST fail (never skip): missing dir, wrong layout,
    //    missing invite support, and missing p2p-sidecar/node_modules.
    assert.equal(resolveCrossRepoTarget({ HERMES_REPO: path.join(scratch, 'does-not-exist') }).action, 'fail')
    assert.equal(resolveCrossRepoTarget({ HERMES_REPO: standaloneDir }).action, 'fail')

    const legacyNoInvite = path.join(scratch, 'legacy-no-invite')
    fs.mkdirSync(path.join(legacyNoInvite, 'lib'), { recursive: true })
    fs.mkdirSync(path.join(legacyNoInvite, 'p2p-sidecar/node_modules'), { recursive: true })
    fs.writeFileSync(path.join(legacyNoInvite, 'lib/p2p.py'), '# old\n')
    fs.writeFileSync(path.join(legacyNoInvite, 'p2p-sidecar/server.mjs'), '// old\n')
    assert.equal(resolveCrossRepoTarget({ HERMES_REPO: legacyNoInvite }).action, 'fail')

    const legacyNoNm = path.join(scratch, 'legacy-no-nm')
    fs.mkdirSync(path.join(legacyNoNm, 'lib'), { recursive: true })
    fs.mkdirSync(path.join(legacyNoNm, 'p2p-sidecar'), { recursive: true })
    fs.writeFileSync(path.join(legacyNoNm, 'lib/p2p.py'), 'PREFIX = "hermes-p2p-v1:"\ndef create_invite(): pass\n')
    fs.writeFileSync(path.join(legacyNoNm, 'p2p-sidecar/server.mjs'), '// redeemed\n')
    assert.equal(resolveCrossRepoTarget({ HERMES_REPO: legacyNoNm }).action, 'fail')

    // 6. Legacy layout (with and without ticket-relay.mjs) detected under HERMES_REPO.
    const legacyDir = path.join(scratch, 'legacy')
    fs.mkdirSync(path.join(legacyDir, 'lib'), { recursive: true })
    fs.mkdirSync(path.join(legacyDir, 'p2p-sidecar/node_modules'), { recursive: true })
    fs.writeFileSync(path.join(legacyDir, 'lib/p2p.py'), 'PREFIX = "hermes-p2p-v1:"\ndef create_invite(): pass\n')
    fs.writeFileSync(path.join(legacyDir, 'p2p-sidecar/server.mjs'), '// redeemed\n')

    const legacyPreRelay = resolveCrossRepoTarget({ HERMES_REPO: legacyDir })
    assert.equal(legacyPreRelay.action, 'run')
    assert.equal(legacyPreRelay.target.mode, 'legacy')
    assert.equal(legacyPreRelay.target.usesTicketSock, false)

    fs.writeFileSync(path.join(legacyDir, 'p2p-sidecar/server.mjs'), '// redeemed --ticket-sock\n')
    fs.writeFileSync(path.join(legacyDir, 'p2p-sidecar/ticket-relay.mjs'), '// relay\n')
    const legacyRelay = resolveCrossRepoTarget({ HERMES_REPO: legacyDir })
    assert.equal(legacyRelay.action, 'run')
    assert.equal(legacyRelay.target.mode, 'legacy')
    assert.equal(legacyRelay.target.usesTicketSock, true)

    // 7. HERMES_P2P_REPO takes precedence over HERMES_REPO; blank or invalid HERMES_P2P_REPO
    //    MUST FAIL and never silently fall back to a valid HERMES_REPO.
    const prefRes = resolveCrossRepoTarget({ HERMES_P2P_REPO: standaloneDir, HERMES_REPO: legacyDir })
    assert.equal(prefRes.action, 'run')
    assert.equal(prefRes.target.mode, 'standalone')

    assert.equal(resolveCrossRepoTarget({ HERMES_P2P_REPO: '', HERMES_REPO: legacyDir }).action, 'fail')
    assert.equal(resolveCrossRepoTarget({ HERMES_P2P_REPO: '   ', HERMES_REPO: legacyDir }).action, 'fail')
    const invalidPrefRes = resolveCrossRepoTarget({ HERMES_P2P_REPO: legacyDir, HERMES_REPO: legacyDir })
    assert.equal(invalidPrefRes.action, 'fail')
  } finally {
    fs.rmSync(scratch, { recursive: true, force: true })
  }
})

test('legacy HERMES_REPO runtime failures in lib/p2p.py fail instead of skipping', (t) => {
  // Only the legacy path needs python3; the default and standalone-only runs must not.
  if (spawnSync('python3', ['-c', 'pass']).status !== 0) { t.skip('python3 unavailable (only needed for the legacy HERMES_REPO path)'); return }
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-native-p2p-legacy-fail-'))
  try {
    fs.mkdirSync(path.join(scratch, 'lib'), { recursive: true })
    fs.mkdirSync(path.join(scratch, 'state'), { recursive: true })
    fs.mkdirSync(path.join(scratch, 'home'), { recursive: true })
    fs.writeFileSync(
      path.join(scratch, 'lib/p2p.py'),
      'PREFIX = "hermes-p2p-v1:"\ndef create_or_read_key(s): raise RuntimeError("boom-legacy-py")\ndef create_invite(*a, **kw): pass\n'
    )
    assert.throws(
      () => mintLegacyInvite(scratch, path.join(scratch, 'state'), '127.0.0.1:49737', path.join(scratch, 'home')),
      /legacy HERMES_REPO lib\/p2p\.py create_invite failed.*boom-legacy-py/s
    )
  } finally {
    fs.rmSync(scratch, { recursive: true, force: true })
  }
})

test('standalone e2e root guard fails early with a clear explanation when euid is 0', () => {
  assert.doesNotThrow(() => assertNotRootForStandalone(() => 1000))
  // `null` (not `undefined`, which would pick the default process.geteuid) = no geteuid on this platform
  assert.doesNotThrow(() => assertNotRootForStandalone(null))
  assert.throws(
    () => assertNotRootForStandalone(() => 0),
    /cannot run as root \(euid 0\).*privilege drop.*non-root/i
  )
  assert.throws(
    () => runStandaloneCli({ binPath: '/nonexistent', cliPath: '/nonexistent' }, ['key'], {}, '/tmp', () => 0),
    /cannot run as root \(euid 0\)/i
  )
})

function runStandaloneCli (target, cliArgs, baseEnv, emptyCfgDir, geteuid = process.geteuid) {
  assertNotRootForStandalone(geteuid)
  const env = {
    ...baseEnv,
    HERMES_P2P_CONFIG_DIR: emptyCfgDir,
    HERMES_P2P_NODE: process.execPath
  }
  if (process.platform !== 'win32') {
    let executable = false
    try {
      fs.accessSync(target.binPath, fs.constants.X_OK)
      executable = true
    } catch {}
    if (executable) {
      return spawnSync(target.binPath, cliArgs, { encoding: 'utf8', env, timeout: 15000 })
    }
    return spawnSync('sh', [target.binPath, ...cliArgs], { encoding: 'utf8', env, timeout: 15000 })
  }
  return spawnSync(process.execPath, [target.cliPath, ...cliArgs], { encoding: 'utf8', env, timeout: 15000 })
}

test('cross-repo e2e: worklet <-> real hermes-p2p (or deprecated HERMES_REPO) sidecar with invite redemption', async (t) => {
  const resolution = resolveCrossRepoTarget(process.env)
  if (resolution.action === 'fail') {
    assert.fail(resolution.reason)
  }
  if (resolution.action === 'skip') {
    t.skip(`SKIP: ${resolution.reason}`)
    return
  }
  const support = resolution.target
  if (support.mode === 'standalone') {
    assertNotRootForStandalone()
  }

  // Build the Rust cross-repo helper BEFORE creating the 300-second invite so a cold Cargo build
  // cannot cause the invite to expire before redemption begins. Respect CARGO_TARGET_DIR if set.
  const targetDir = process.env.CARGO_TARGET_DIR
    ? path.resolve(process.env.CARGO_TARGET_DIR)
    : path.join(REPO_ROOT, 'target')
  const cargoEnv = process.env.CARGO_TARGET_DIR
    ? { ...process.env, CARGO_TARGET_DIR: targetDir }
    : process.env
  const buildRes = spawnSync(
    'cargo',
    ['build', '--locked', '--manifest-path', path.join(REPO_ROOT, 'core/Cargo.toml'), '--example', 'p2p_stdio_redeem'],
    { encoding: 'utf8', env: cargoEnv }
  )
  assert.equal(
    buildRes.status,
    0,
    `failed to build Rust cross-repo helper p2p_stdio_redeem:\n${buildRes.stderr}`
  )
  const rustBin = path.join(targetDir, 'debug/examples/p2p_stdio_redeem')
  assert.ok(fs.existsSync(rustBin), `expected Rust example binary at ${rustBin}`)

  // Strictly isolated disposable directory — never touches target repo or /opt/data.
  // Use realpathSync + 0700 so standalone hermes-p2p's trusted-ancestry checks pass everywhere.
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-native-p2p-e2e-'))
  const realTmpDir = fs.realpathSync(tmpDir)
  fs.chmodSync(realTmpDir, 0o700)
  const stateDir = path.join(realTmpDir, 'p2p')
  fs.mkdirSync(stateDir, { mode: 0o700 })
  fs.chmodSync(stateDir, 0o700)
  const fakeHomeDir = path.join(realTmpDir, 'home')
  fs.mkdirSync(fakeHomeDir, { mode: 0o700 })
  fs.chmodSync(fakeHomeDir, 0o700)
  const emptyCfgDir = path.join(realTmpDir, 'empty-cfg')
  fs.mkdirSync(emptyCfgDir, { mode: 0o700 })
  fs.chmodSync(emptyCfgDir, 0o700)

  const cleanups = [() => { fs.rmSync(realTmpDir, { recursive: true, force: true }) }]
  t.after(async () => {
    for (const fn of cleanups.reverse()) {
      await fn()
    }
  })

  const nodeDir = path.dirname(process.execPath)
  const sanitisedBaseEnv = {
    PATH: `${nodeDir}:${process.env.PATH || '/usr/local/bin:/usr/bin:/bin'}`,
    HOME: fakeHomeDir,
    TMPDIR: realTmpDir,
    LANG: 'C.UTF-8'
  }

  // 1. Local loopback HyperDHT testnet.
  const tn = await createTestnet(3)
  const bsSpec = `${tn.bootstrap[0].host}:${tn.bootstrap[0].port}`
  cleanups.push(() => tn.destroy())

  // 2. Fake local Hermes gateway + fake `hermes gateway tickets --serve --json` script.
  const seenTickets = []
  const gw = http.createServer((req, res) => {
    const ticket = req.headers['x-hermes-gateway-ticket']
    seenTickets.push(ticket)
    const body = JSON.stringify({ ok: true, path: req.url, had_ticket: Boolean(ticket) })
    res.writeHead(200, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(body) })
    res.end(body)
  })
  gw.on('upgrade', (req, socket) => {
    const key = req.headers['sec-websocket-key']
    const accept = crypto.createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64')
    const protos = String(req.headers['sec-websocket-protocol'] || '')
    assert.ok(protos.includes('hermes-gateway-v1'), 'sidecar kept hermes-gateway-v1')
    assert.ok(protos.includes('hermes-gateway-ticket.test-ticket-'), 'sidecar injected ticket')
    socket.write(
      'HTTP/1.1 101 Switching Protocols\r\n' +
      'Upgrade: websocket\r\n' +
      'Connection: Upgrade\r\n' +
      `Sec-WebSocket-Accept: ${accept}\r\n` +
      'Sec-WebSocket-Protocol: hermes-gateway-v1\r\n\r\n'
    )
    socket.end()
  })
  const openGwSockets = new Set()
  gw.on('connection', (sock) => {
    openGwSockets.add(sock)
    sock.on('close', () => openGwSockets.delete(sock))
  })
  await new Promise((resolve) => gw.listen(0, '127.0.0.1', resolve))
  const gwPort = gw.address().port
  cleanups.push(() => new Promise((resolve) => {
    for (const sock of openGwSockets) sock.destroy()
    gw.closeAllConnections?.()
    gw.close(resolve)
  }))

  // 2b. Local fake dev server (HTTP + WebSocket/HMR echo) + guaranteed-unused closed port for D7-B forwarding test.
  const hasForwardSupport = support.mode === 'standalone' && isFile(path.join(support.repoDir, 'src/forward.mjs'))
  let devPort = null
  let closedPort = null
  if (hasForwardSupport) {
    const devSrv = http.createServer((req, res) => {
      const body = `hello-dev-preview:${req.url}`
      res.writeHead(200, { 'content-type': 'text/plain', 'content-length': Buffer.byteLength(body) })
      res.end(body)
    })
    devSrv.on('upgrade', (req, socket) => {
      const key = req.headers['sec-websocket-key'] || ''
      const accept = crypto.createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64')
      socket.write(
        'HTTP/1.1 101 Switching Protocols\r\n' +
        'Upgrade: websocket\r\n' +
        'Connection: Upgrade\r\n' +
        `Sec-WebSocket-Accept: ${accept}\r\n\r\n`
      )
      socket.on('data', (chunk) => { try { socket.write(chunk) } catch {} })
    })
    const openDevSockets = new Set()
    devSrv.on('connection', (sock) => {
      openDevSockets.add(sock)
      sock.on('close', () => openDevSockets.delete(sock))
    })
    await new Promise((resolve) => devSrv.listen(0, '127.0.0.1', resolve))
    devPort = devSrv.address().port
    cleanups.push(() => Promise.race([
      new Promise((resolve) => {
        for (const sock of openDevSockets) sock.destroy()
        devSrv.closeAllConnections?.()
        devSrv.close(resolve)
      }),
      new Promise((resolve) => setTimeout(resolve, 5000))
    ]))

    const probeClosed = net.createServer()
    await new Promise((resolve) => probeClosed.listen(0, '127.0.0.1', resolve))
    closedPort = probeClosed.address().port
    await new Promise((resolve) => probeClosed.close(resolve))
  }

  const fakeHermesBin = path.join(realTmpDir, 'fake-hermes.mjs')
  fs.writeFileSync(
    fakeHermesBin,
    `#!/usr/bin/env node
import readline from 'node:readline'
let seq = 0
process.stdout.write(JSON.stringify({ type: 'hello', protocol: 1, endpoint: { api_origin: 'http://127.0.0.1:${gwPort}' } }) + '\\n')
const rl = readline.createInterface({ input: process.stdin })
rl.on('line', (line) => {
  const req = JSON.parse(line)
  process.stdout.write(JSON.stringify({ id: req.id, ok: true, ticket: 'test-ticket-' + (++seq) }) + '\\n')
})
`,
    { mode: 0o755 }
  )

  // 3. Create server key and invite in disposable `stateDir`.
  //    - Standalone (`HERMES_P2P_REPO`): via `bin/hermes-p2p --state <dir> key|invite --json` (no Python).
  //    - Legacy (`HERMES_REPO`, deprecated): via Python importing `<HERMES_REPO>/lib/p2p.py`.
  let code
  let mintedServerKey
  if (support.mode === 'standalone') {
    const keyOut = runStandaloneCli(support, ['--state', stateDir, 'key', '--json'], sanitisedBaseEnv, emptyCfgDir)
    assert.equal(
      keyOut.status,
      0,
      `standalone hermes-p2p key --json failed (status=${keyOut.status}, err=${keyOut.error?.message || 'none'}):\nstdout=${keyOut.stdout}\nstderr=${keyOut.stderr}`
    )
    const keyDoc = JSON.parse(keyOut.stdout.trim())
    assert.equal(keyDoc.schema_version, 1, 'standalone key --json schema_version')
    assert.match(keyDoc.public_key, /^[0-9a-f]{64}$/, 'standalone key --json public_key')
    mintedServerKey = keyDoc.public_key

    const invOut = runStandaloneCli(
      support,
      [
        '--state', stateDir,
        'invite',
        '--label', 'E2E-Device',
        '--ttl', '300',
        '--name-hint', 'E2EBox',
        '--bootstrap', bsSpec,
        '--json'
      ],
      sanitisedBaseEnv,
      emptyCfgDir
    )
    assert.equal(
      invOut.status,
      0,
      `standalone hermes-p2p invite --json failed (status=${invOut.status}, err=${invOut.error?.message || 'none'}):\nstdout=${invOut.stdout}\nstderr=${invOut.stderr}`
    )
    const invDoc = JSON.parse(invOut.stdout.trim())
    assert.equal(invDoc.schema_version, 1, 'standalone invite --json schema_version')
    assert.equal(invDoc.label, 'E2E-Device', 'standalone invite --json label')
    assert.equal(invDoc.name_hint, 'E2EBox', 'standalone invite --json name_hint')
    assert.deepEqual(invDoc.bootstrap, [bsSpec], 'standalone invite --json bootstrap')
    code = invDoc.code
  } else {
    const legacyInv = mintLegacyInvite(support.repoDir, stateDir, bsSpec, fakeHomeDir)
    mintedServerKey = legacyInv.mintedServerKey
    code = legacyInv.code
  }
  const invite = parseInviteCode(code)
  assert.equal(invite.serverKey, mintedServerKey, 'invite server key matches minted key')

  // 4. Prepare isolated Unix ticket socket path inside disposable realTmpDir (real 0700 dir;
  //    ticket-relay refuses symlinks and sun_path must stay under 108 bytes). Setting
  //    HERMES_P2P_TICKET_SOCK unconditionally guarantees server.mjs can never fall back to
  //    any host `/run/hermes-p2p/tickets.sock`.
  const runDir = path.join(realTmpDir, 'run')
  fs.mkdirSync(runDir, { mode: 0o700 })
  fs.chmodSync(runDir, 0o700)
  const ticketSock = path.join(runDir, 't.sock')
  assert.ok(Buffer.byteLength(ticketSock) < 100, `ticket socket path too long: ${ticketSock}`)

  let relayLogs = ''
  if (support.usesTicketSock) {
    assert.ok(
      support.relayPath,
      `server.mjs expects --ticket-sock but ticket-relay.mjs is missing under ${support.repoDir}`
    )
    let relayExited = null
    const relay = spawn(
      process.execPath,
      [support.relayPath, '--socket', ticketSock, '--hermes-bin', fakeHermesBin],
      {
        stdio: ['ignore', 'pipe', 'pipe'],
        env: sanitisedBaseEnv
      }
    )
    relay.stdout.on('data', (d) => { if (relayLogs.length < 8192) relayLogs += d.toString('utf8') })
    relay.stderr.on('data', (d) => { if (relayLogs.length < 8192) relayLogs += d.toString('utf8') })
    relay.on('exit', (code, sig) => { relayExited = `${code ?? sig}` })
    cleanups.push(() => new Promise((resolve) => {
      if (relay.exitCode !== null || relay.signalCode !== null) return resolve()
      const timer = setTimeout(() => { try { relay.kill('SIGKILL') } catch {}; resolve() }, 1500)
      relay.once('exit', () => { clearTimeout(timer); resolve() })
      try { relay.kill('SIGTERM') } catch { clearTimeout(timer); resolve() }
    }))

    const sockDeadline = Date.now() + 10000
    let sockReady = false
    while (Date.now() < sockDeadline) {
      if (relayExited !== null) break
      try {
        if (fs.lstatSync(ticketSock).isSocket()) {
          sockReady = true
          break
        }
      } catch {}
      await new Promise((r) => setTimeout(r, 50))
    }
    assert.ok(
      sockReady,
      `ticket-relay did not create ${ticketSock} (exited=${relayExited}); logs:\n${relayLogs}`
    )
  }

  // Spawn real `server.mjs` with sanitised env & local bootstrap only.
  const sidecarArgs = [support.srvPath, '--state', stateDir, '--bootstrap', bsSpec]
  const sidecarEnv = {
    ...sanitisedBaseEnv,
    HERMES_P2P_TICKET_SOCK: ticketSock,
    P2P_HOST: '127.0.0.1',
    P2P_ALLOW_POLL_MS: '200',
    ...(hasForwardSupport ? { P2P_FORWARD_PORTS: `${devPort},${closedPort}` } : {})
  }
  if (support.usesTicketSock) {
    sidecarArgs.push('--ticket-sock', ticketSock)
  } else {
    // Pre-relay legacy contract: server.mjs spawns P2P_HERMES_BIN directly.
    sidecarEnv.P2P_HERMES_BIN = fakeHermesBin
  }
  let sidecarLogs = ''
  let sidecarExited = null
  const sidecar = spawn(process.execPath, sidecarArgs, {
    stdio: ['ignore', 'pipe', 'pipe'],
    env: sidecarEnv
  })
  sidecar.stdout.on('data', (d) => { if (sidecarLogs.length < 8192) sidecarLogs += d.toString('utf8') })
  sidecar.stderr.on('data', (d) => { if (sidecarLogs.length < 8192) sidecarLogs += d.toString('utf8') })
  sidecar.on('exit', (code, sig) => { sidecarExited = `${code ?? sig}` })
  cleanups.push(() => new Promise((resolve) => {
    if (sidecar.exitCode !== null || sidecar.signalCode !== null) return resolve()
    const timer = setTimeout(() => { try { sidecar.kill('SIGKILL') } catch {}; resolve() }, 1500)
    sidecar.once('exit', () => { clearTimeout(timer); resolve() })
    try { sidecar.kill('SIGTERM') } catch { clearTimeout(timer); resolve() }
  }))

  // Wait for status.json to show announced === true and pending invite listening.
  const statusFile = path.join(stateDir, 'status.json')
  const deadline = Date.now() + 15000
  let sidecarReady = false
  while (Date.now() < deadline) {
    if (sidecarExited !== null) break
    if (fs.existsSync(statusFile)) {
      try {
        const st = JSON.parse(fs.readFileSync(statusFile, 'utf8'))
        if (st.announced && Array.isArray(st.pending_invites) && st.pending_invites.some((i) => i.listening)) {
          sidecarReady = true
          break
        }
      } catch {}
    }
    await new Promise((r) => setTimeout(r, 150))
  }
  assert.ok(
    sidecarReady,
    `sidecar did not announce and listen on invite before timeout (exited=${sidecarExited}); sidecar logs:\n${sidecarLogs}\nrelay logs:\n${relayLogs}`
  )

  // 5. Parse & redeem the invite code through the REAL Rust core (`parse_p2p_invite` +
  //    `HermesClient::redeem_p2p_invite`) bridged over binary IPC to our worklet -> real sidecar!
  const rustOutJson = path.join(realTmpDir, 'rust-redeem-result.json')
  const rustConfigDir = path.join(realTmpDir, 'rust-config')
  fs.mkdirSync(rustConfigDir, { recursive: true })

  const [rustHostIpc, rustWorkletIpc] = makeDuplexPair()
  const rustWorklet = createWorkletHost({
    ipc: rustWorkletIpc,
    DHT,
    createDhtOptions: (opts) => ({ ...opts, ephemeral: true, host: '127.0.0.1' })
  })
  cleanups.push(() => rustWorklet.shutdown())

  const rustProc = spawn(rustBin, [code, rustConfigDir, rustOutJson], {
    stdio: ['pipe', 'pipe', 'pipe'],
    env: { PATH: process.env.PATH || '/usr/bin:/bin', HOME: fakeHomeDir, TMPDIR: realTmpDir }
  })
  let rustStderr = ''
  rustProc.stderr.on('data', (d) => { rustStderr += d.toString('utf8') })
  rustHostIpc.pipe(rustProc.stdin)
  rustProc.stdout.pipe(rustHostIpc)

  const rustExitCode = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      try { rustProc.kill('SIGKILL') } catch {}
      reject(new Error(`p2p_stdio_redeem timed out; stderr=${rustStderr}\nsidecar:\n${sidecarLogs}\nrelay:\n${relayLogs}`))
    }, 20000)
    rustProc.on('exit', (c) => { clearTimeout(timer); resolve(c) })
    rustProc.on('error', (e) => { clearTimeout(timer); reject(e) })
  })
  assert.equal(
    rustExitCode,
    0,
    `Rust parse + redeem failed (exit ${rustExitCode}): ${rustStderr}\nsidecar:\n${sidecarLogs}\nrelay:\n${relayLogs}`
  )
  const rustResult = JSON.parse(fs.readFileSync(rustOutJson, 'utf8'))
  assert.equal(rustResult.status, 'paired', 'Rust redeem must return Paired')
  assert.equal(rustResult.preview.server_key, invite.serverKey, 'Rust preview server_key matches minted invite')
  assert.equal(rustResult.preview.listener_key, invite.listenerKey, 'Rust preview listener_key matches minted invite')
  assert.equal(rustResult.preview.name_hint, 'E2EBox', 'Rust preview name_hint matches minted invite')
  assert.deepEqual(rustResult.preview.bootstrap, [bsSpec], 'Rust preview bootstrap matches minted invite')
  assert.equal(rustResult.gateway.p2p_pending, false, 'Rust gateway must be paired (p2p_pending=false)')
  assert.equal(rustResult.gateway.p2p_label, 'E2E-Device', 'Rust gateway label must match sidecar reply')
  assert.equal(rustResult.gateway.p2p_server_key, invite.serverKey)
  assert.ok(/^[0-9a-f]{64}$/.test(rustResult.device_seed_hex), 'Rust persisted a 32-byte device seed')

  if (support.mode === 'standalone') {
    const listOut = runStandaloneCli(support, ['--state', stateDir, 'list', '--json'], sanitisedBaseEnv, emptyCfgDir)
    assert.equal(
      listOut.status,
      0,
      `standalone hermes-p2p list --json failed (status=${listOut.status}):\n${listOut.stderr}`
    )
    const listDoc = JSON.parse(listOut.stdout.trim())
    assert.equal(listDoc.schema_version, 1)
    assert.ok(
      Array.isArray(listDoc.paired) && listDoc.paired.some(
        (d) => d.label === 'E2E-Device' && d.key === rustResult.gateway.p2p_device_public_key
      ),
      `expected redeemed device in standalone list --json, got: ${listOut.stdout}`
    )
  }

  // 6. Now use the EXACT device identity minted & paired by Rust to run REST + WS through
  //    our worklet -> real sidecar -> fake local gateway!
  const [hostIpc, workletIpc] = makeDuplexPair()
  const host = createWorkletHost({
    ipc: workletIpc,
    DHT,
    createDhtOptions: (opts) => ({ ...opts, ephemeral: true, host: '127.0.0.1' })
  })
  cleanups.push(() => host.shutdown())

  const dec = new FrameDecoder()
  const waiters = []
  const streams = new Map()
  hostIpc.on('data', (chunk) => {
    for (const f of dec.push(chunk)) {
      if (f.type === FrameType.CONTROL) {
        const msg = JSON.parse(b4a.toString(f.payload, 'utf8'))
        const idx = waiters.findIndex((w) => w.pred(msg))
        if (idx >= 0) {
          const [w] = waiters.splice(idx, 1)
          w.resolve(msg)
        }
      } else {
        streams.get(f.streamId)?.(f)
      }
    }
  })
  const waitCtrl = (pred) => new Promise((resolve) => waiters.push({ pred, resolve }))
  await waitCtrl((m) => m.op === 'ready')

  let reqId = 1
  let streamId = 1
  async function dial (targetKey, deviceSeed) {
    const rid = reqId++
    const sid = streamId++
    const buf = []
    let cb = null
    streams.set(sid, (f) => { if (cb) cb(f); else buf.push(f) })
    const p = waitCtrl((m) => (m.op === 'opened' || m.op === 'open_error') && m.req_id === rid)
    hostIpc.write(encodeControl({
      op: 'open', proto: 1, req_id: rid, stream_id: sid, gateway_id: 'e2e',
      target_key: targetKey, device_seed: deviceSeed, bootstrap: [bsSpec], timeout_ms: 10000
    }))
    const rep = await p
    if (rep.op !== 'opened') throw new Error(`open failed: ${rep.code} ${rep.message}`)
    return {
      sid,
      write: (s) => hostIpc.write(encodeFrame(FrameType.DATA, sid, b4a.from(s))),
      eof: () => hostIpc.write(encodeEof(sid)),
      reset: () => hostIpc.write(encodeReset(sid, 'done')),
      readUntil: (needle, timeoutMs = 10000) => new Promise((resolve, reject) => {
        let acc = Buffer.alloc(0)
        let unacked = 0
        const timer = setTimeout(() => reject(new Error(`readUntil(${needle}) timed out; got:\n${acc.toString('utf8')}`)), timeoutMs)
        const finish = (fn, val) => { clearTimeout(timer); cb = null; fn(val) }
        const onF = (f) => {
          if (f.type === FrameType.DATA) {
            acc = Buffer.concat([acc, Buffer.from(f.payload)])
            unacked += f.payload.byteLength
            if (unacked >= WINDOW_REFILL_THRESHOLD) { hostIpc.write(encodeWindowUpdate(sid, unacked)); unacked = 0 }
            const idx = acc.indexOf(needle)
            if (idx >= 0) {
              const tail = acc.subarray(idx + Buffer.byteLength(needle))
              if (tail.length > 0) buf.unshift({ type: FrameType.DATA, payload: tail })
              return finish(resolve, acc.subarray(0, idx + Buffer.byteLength(needle)))
            }
          } else if (f.type === FrameType.EOF) finish(reject, new Error(`EOF before ${needle}; got:\n${acc.toString('utf8')}`))
          else if (f.type === FrameType.RESET) finish(reject, new Error(`reset before ${needle}`))
        }
        cb = onF
        while (buf.length && cb === onF) onF(buf.shift())
      }),
      readAll: (timeoutMs = 10000) => new Promise((resolve, reject) => {
        const out = []
        let unacked = 0
        const timer = setTimeout(() => reject(new Error('readAll timed out')), timeoutMs)
        const finish = (fn, val) => { clearTimeout(timer); cb = null; fn(val) }
        const onF = (f) => {
          if (f.type === FrameType.DATA) {
            out.push(f.payload)
            unacked += f.payload.byteLength
            if (unacked >= WINDOW_REFILL_THRESHOLD) { hostIpc.write(encodeWindowUpdate(sid, unacked)); unacked = 0 }
          } else if (f.type === FrameType.EOF) finish(resolve, b4a.concat(out))
          else if (f.type === FrameType.RESET) finish(reject, new Error('reset'))
        }
        cb = onF
        while (buf.length && cb === onF) onF(buf.shift())
      })
    }
  }

  const deviceSeed = rustResult.device_seed_hex

  // REST through worklet -> real sidecar -> fake gateway using Rust's redeemed identity!
  const hs = await dial(invite.serverKey, deviceSeed)
  hs.write('GET /api/profiles HTTP/1.1\r\nHost: hermes-p2p.invalid\r\nConnection: close\r\n\r\n')
  hs.eof()
  const httpRaw = b4a.toString(await hs.readAll(), 'utf8')
  assert.ok(httpRaw.includes('200 OK'), `expected 200 OK, got:\n${httpRaw}\nsidecar:\n${sidecarLogs}\nrelay:\n${relayLogs}`)
  assert.ok(httpRaw.includes('"had_ticket":true'))
  assert.ok(seenTickets.length >= 1)

  // WS upgrade through worklet -> real sidecar -> fake gateway using Rust's redeemed identity!
  const ws = await dial(invite.serverKey, deviceSeed)
  ws.write(
    'GET /api/ws HTTP/1.1\r\nHost: hermes-p2p.invalid\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n' +
    `Sec-WebSocket-Key: ${crypto.randomBytes(16).toString('base64')}\r\nSec-WebSocket-Version: 13\r\n` +
    'Sec-WebSocket-Protocol: hermes-gateway-v1\r\n\r\n'
  )
  const wsRaw = b4a.toString(await ws.readAll(), 'utf8')
  assert.ok(wsRaw.startsWith('HTTP/1.1 101 Switching Protocols'), `expected 101, got:\n${wsRaw}\nsidecar:\n${sidecarLogs}\nrelay:\n${relayLogs}`)

  // 7. Dev-server localhost TCP forwarding (D2/D7-B) over the SAME route against MR A's server.
  if (hasForwardSupport) {
    const ticketsBefore = seenTickets.length

    // 7a. HTTP round-trip: send upgrade head ONLY (nothing pipelined before 101), wait for 101 + marker, then HTTP GET.
    const fwdHttp = await dial(invite.serverKey, deviceSeed)
    fwdHttp.write(
      `GET /_hermes-p2p/v1/tcp/${devPort} HTTP/1.1\r\n` +
      'Host: hermes-p2p.invalid\r\n' +
      'Connection: Upgrade\r\n' +
      'Upgrade: hermes-p2p-tcp\r\n\r\n'
    )
    const upgradeHead = (await fwdHttp.readUntil('\r\n\r\n')).toString('utf8')
    assert.ok(upgradeHead.startsWith('HTTP/1.1 101 Switching Protocols'), `expected 101, got:\n${upgradeHead}`)
    assert.match(upgradeHead, /X-Hermes-P2P-Forward:\s*1/i, '101 reply must carry marker header')

    fwdHttp.write('GET /vite-check HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n')
    const devHttpRaw = b4a.toString(await fwdHttp.readAll(), 'utf8')
    assert.ok(devHttpRaw.includes('200 OK') && devHttpRaw.includes('hello-dev-preview:/vite-check'), `unexpected dev HTTP reply:\n${devHttpRaw}`)
    assert.equal(seenTickets.length, ticketsBefore, 'forwarding must never mint gateway tickets')

    // 7b. WebSocket / HMR upgrade + bidirectional byte echo over a second forwarded TCP stream.
    const fwdWs = await dial(invite.serverKey, deviceSeed)
    fwdWs.write(
      `GET /_hermes-p2p/v1/tcp/${devPort} HTTP/1.1\r\n` +
      'Host: hermes-p2p.invalid\r\n' +
      'Connection: Upgrade\r\n' +
      'Upgrade: hermes-p2p-tcp\r\n\r\n'
    )
    const wsUpHead = (await fwdWs.readUntil('\r\n\r\n')).toString('utf8')
    assert.ok(wsUpHead.startsWith('HTTP/1.1 101 Switching Protocols'), `expected 101, got:\n${wsUpHead}`)
    fwdWs.write(
      'GET /hmr HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n' +
      `Sec-WebSocket-Key: ${crypto.randomBytes(16).toString('base64')}\r\nSec-WebSocket-Version: 13\r\n\r\n`
    )
    const hmrHead = (await fwdWs.readUntil('\r\n\r\n')).toString('utf8')
    assert.ok(hmrHead.startsWith('HTTP/1.1 101 Switching Protocols'), `expected inner WS 101, got:\n${hmrHead}`)
    fwdWs.write('HMR-FRAME-OK')
    const echoed = (await fwdWs.readUntil('HMR-FRAME-OK')).toString('utf8')
    assert.equal(echoed, 'HMR-FRAME-OK')
    fwdWs.reset()

    // 7c. Hard-denied port (5432 Postgres) -> 403 + X-Hermes-P2P-Forward: 1 + {"code":"port_not_allowed"}.
    const fwdDenied = await dial(invite.serverKey, deviceSeed)
    fwdDenied.write(
      'GET /_hermes-p2p/v1/tcp/5432 HTTP/1.1\r\n' +
      'Host: hermes-p2p.invalid\r\n' +
      'Connection: Upgrade\r\n' +
      'Upgrade: hermes-p2p-tcp\r\n\r\n'
    )
    const deniedRaw = b4a.toString(await fwdDenied.readAll(), 'utf8')
    assert.ok(deniedRaw.startsWith('HTTP/1.1 403 Forbidden'), `expected 403, got:\n${deniedRaw}`)
    assert.match(deniedRaw, /X-Hermes-P2P-Forward:\s*1/i)
    assert.ok(deniedRaw.includes('"code":"port_not_allowed"'), `expected port_not_allowed, got:\n${deniedRaw}`)

    // 7d. Allowlisted port with nothing listening -> 502 + X-Hermes-P2P-Forward: 1 + {"code":"connect_refused"}.
    const fwdRefused = await dial(invite.serverKey, deviceSeed)
    fwdRefused.write(
      `GET /_hermes-p2p/v1/tcp/${closedPort} HTTP/1.1\r\n` +
      'Host: hermes-p2p.invalid\r\n' +
      'Connection: Upgrade\r\n' +
      'Upgrade: hermes-p2p-tcp\r\n\r\n'
    )
    const refusedRaw = b4a.toString(await fwdRefused.readAll(), 'utf8')
    assert.ok(refusedRaw.startsWith('HTTP/1.1 502 Bad Gateway'), `expected 502, got:\n${refusedRaw}`)
    assert.match(refusedRaw, /X-Hermes-P2P-Forward:\s*1/i)
    assert.ok(refusedRaw.includes('"code":"connect_refused"'), `expected connect_refused, got:\n${refusedRaw}`)
  }
})
