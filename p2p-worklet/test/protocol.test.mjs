import test from 'node:test'
import assert from 'node:assert/strict'
import crypto from 'node:crypto'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import DHT from 'hyperdht'
import b4a from 'b4a'

import {
  FrameDecoder,
  FrameType,
  KEEPALIVE_HTTP_REQUEST,
  MAX_FRAME_PAYLOAD,
  classifyDialError,
  createKeepaliveResponseParser,
  encodeControl,
  encodeEof,
  encodeFrame,
  encodeReset,
  encodeWindowUpdate,
  extractDiagnosticErrorCode,
  gatewayIdPrefix,
  isNonFatalDhtRejection,
  isPunchRetryableCode,
  readU32BE,
  sanitiseDiagCode,
  sanitiseErrorMessage,
  validateBootstrapList,
  validateBootstrapSpec
} from '../src/protocol.cjs'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const VECTORS_PATH = path.resolve(__dirname, '../../core/tests/fixtures/p2p-invite-vectors.json')
const EXPECTED_VECTORS_SHA256 = '86d579a9b80e53f45044371e75d48ca54b94db979078ed8abbae18cb1781c6a1'
const LINK_VECTORS_PATH = path.resolve(__dirname, '../../core/tests/fixtures/p2p-pairing-link-vectors.json')
const EXPECTED_LINK_VECTORS_SHA256 = '9871d43d643f0f2b8b034c636d994df6dec82f2cbc751abc71d83adad029ad39'

const INVITE_SALT = Buffer.from('hermes-p2p-invite-v1', 'ascii')
const INVITE_PREFIX = 'hermes-p2p-v1:'
const INVITE_MAX_CODE_LEN = 4096
const INVITE_MAX_BOOTSTRAP = 8
const INVITE_MAX_NAME_LEN = 64
const INVITE_MAX_JSON_DEPTH = 32
const HEX64_LOWER_RE = /^[0-9a-f]{64}$/
const B64URL_NOPAD_RE = /^[A-Za-z0-9_-]+$/
const JSON_NUM_RE = /^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?/
const JSON_INT_RE = /^-?(?:0|[1-9][0-9]*)$/
const FORBIDDEN_TEXT_CHAR_RE = /[\p{C}\p{Zl}\p{Zp}]|(?! )\p{Zs}/u
const UTF8_STRICT = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true })

class InviteError extends Error {
  constructor (code, message) {
    super(message)
    this.name = 'InviteError'
    this.code = code
  }
}

function b64uEncode (buf) {
  return Buffer.from(buf).toString('base64url')
}

function b64uDecodeNoPad (str, expectedLen = null) {
  if (typeof str !== 'string' || !str || !B64URL_NOPAD_RE.test(str)) {
    throw new Error('invalid base64url characters')
  }
  if (str.length % 4 === 1) {
    throw new Error('invalid base64url length')
  }
  const buf = Buffer.from(str, 'base64url')
  if (buf.toString('base64url') !== str) {
    throw new Error('non-canonical base64url encoding')
  }
  if (expectedLen !== null && buf.length !== expectedLen) {
    throw new Error(`expected ${expectedLen} decoded bytes, got ${buf.length}`)
  }
  return buf
}

function hasLoneSurrogate (str) {
  for (let k = 0; k < str.length; k++) {
    const cu = str.charCodeAt(k)
    if (cu >= 0xd800 && cu <= 0xdbff) {
      if (k + 1 >= str.length) return true
      const next = str.charCodeAt(k + 1)
      if (next < 0xdc00 || next > 0xdfff) return true
      k++
    } else if (cu >= 0xdc00 && cu <= 0xdfff) {
      return true
    }
  }
  return false
}

function parseStrictJson (text, strictIntKeys = null, bigIntKeys = null, outBadIntKeys = null) {
  let i = 0
  const n = text.length
  let dupKey = null
  const badIntKeys = outBadIntKeys || new Set()

  function skipWs () {
    while (i < n) {
      const c = text.charCodeAt(i)
      if (c === 0x20 || c === 0x09 || c === 0x0a || c === 0x0d) i++
      else break
    }
  }

  function parseString () {
    if (text.charCodeAt(i) !== 0x22) throw new InviteError('bad_json', 'expected string')
    const start = i
    i++
    while (i < n) {
      const c = text.charCodeAt(i)
      if (c < 0x20) throw new InviteError('bad_json', 'unescaped control character in JSON string')
      if (c === 0x5c) {
        i++
        if (i >= n) throw new InviteError('bad_json', 'unterminated escape in JSON string')
        const esc = text[i]
        if (esc === 'u') {
          const hex = text.slice(i + 1, i + 5)
          if (!/^[0-9a-fA-F]{4}$/.test(hex)) throw new InviteError('bad_json', 'invalid unicode escape')
          i += 5
        } else if ('"\\/bfnrt'.includes(esc)) {
          i++
        } else {
          throw new InviteError('bad_json', 'invalid escape sequence')
        }
      } else if (c === 0x22) {
        i++
        let val
        try {
          val = JSON.parse(text.slice(start, i))
        } catch {
          throw new InviteError('bad_json', 'invalid JSON string')
        }
        if (hasLoneSurrogate(val)) {
          throw new InviteError('bad_json', 'lone surrogate in JSON string')
        }
        return val
      } else {
        i++
      }
    }
    throw new InviteError('bad_json', 'unterminated JSON string')
  }

  function parseNumber (intFieldKey, allowBigInt) {
    const m = JSON_NUM_RE.exec(text.slice(i))
    if (!m) throw new InviteError('bad_json', 'invalid JSON number')
    const raw = m[0]
    i += raw.length
    const isIntLit = JSON_INT_RE.test(raw)
    if (allowBigInt && isIntLit) {
      const num = Number(raw)
      if (Number.isSafeInteger(num)) return num
      try {
        return BigInt(raw)
      } catch {
        throw new InviteError('bad_json', 'invalid integer literal')
      }
    }
    const val = Number(raw)
    if (!Number.isFinite(val)) throw new InviteError('bad_json', 'non-finite JSON number')
    if (intFieldKey !== null && !isIntLit) {
      badIntKeys.add(intFieldKey)
    }
    return val
  }

  function parseArray (depth) {
    if (depth > INVITE_MAX_JSON_DEPTH) throw new InviteError('bad_json', 'JSON nesting too deep')
    i++
    skipWs()
    const arr = []
    if (i < n && text[i] === ']') {
      i++
      return arr
    }
    while (true) {
      skipWs()
      arr.push(parseValue(depth + 1, null, false))
      skipWs()
      if (i >= n) throw new InviteError('bad_json', 'unterminated JSON array')
      if (text[i] === ']') {
        i++
        return arr
      }
      if (text[i] !== ',') throw new InviteError('bad_json', 'expected comma in JSON array')
      i++
    }
  }

  function parseObject (depth) {
    if (depth > INVITE_MAX_JSON_DEPTH) throw new InviteError('bad_json', 'JSON nesting too deep')
    i++
    skipWs()
    const obj = Object.create(null)
    const seen = new Set()
    if (i < n && text[i] === '}') {
      i++
      return obj
    }
    while (true) {
      skipWs()
      if (i >= n || text[i] !== '"') throw new InviteError('bad_json', 'expected object key string')
      const key = parseString()
      if (seen.has(key) && dupKey === null) {
        dupKey = key
      }
      seen.add(key)
      skipWs()
      if (i >= n || text[i] !== ':') throw new InviteError('bad_json', 'expected colon after object key')
      i++
      skipWs()
      const intFieldKey = (depth === 0 && strictIntKeys && strictIntKeys.has(key)) ? key : null
      const wantBigInt = Boolean(depth === 0 && bigIntKeys && bigIntKeys.has(key))
      obj[key] = parseValue(depth + 1, intFieldKey, wantBigInt)
      skipWs()
      if (i >= n) throw new InviteError('bad_json', 'unterminated JSON object')
      if (text[i] === '}') {
        i++
        return obj
      }
      if (text[i] !== ',') throw new InviteError('bad_json', 'expected comma in JSON object')
      i++
    }
  }

  function parseValue (depth, intFieldKey, allowBigInt) {
    if (i >= n) throw new InviteError('bad_json', 'unexpected end of JSON')
    const ch = text[i]
    if (ch === '{') return parseObject(depth)
    if (ch === '[') return parseArray(depth)
    if (ch === '"') return parseString()
    if (ch === 't' && text.startsWith('true', i)) { i += 4; return true }
    if (ch === 'f' && text.startsWith('false', i)) { i += 5; return false }
    if (ch === 'n' && text.startsWith('null', i)) { i += 4; return null }
    if (ch === '-' || (ch >= '0' && ch <= '9')) return parseNumber(intFieldKey, allowBigInt)
    throw new InviteError('bad_json', 'unexpected token in JSON')
  }

  skipWs()
  const val = parseValue(0, null, false)
  skipWs()
  if (i !== n) throw new InviteError('bad_json', 'trailing data after JSON value')
  if (dupKey !== null) {
    throw new InviteError('duplicate_key', `duplicate JSON key: ${JSON.stringify(dupKey)}`)
  }
  if (!outBadIntKeys && badIntKeys.size > 0) {
    throw new InviteError('bad_field', 'expected integer literal')
  }
  return val
}

function deriveInvite (tBuf) {
  const listenerSeed = Buffer.from(crypto.hkdfSync('sha256', tBuf, INVITE_SALT, Buffer.from('keypair', 'ascii'), 32))
  const kp = DHT.keyPair(listenerSeed)
  const listenerPub = b4a.toString(kp.publicKey, 'hex')
  const auth = Buffer.from(crypto.hkdfSync('sha256', tBuf, INVITE_SALT, Buffer.from('auth', 'ascii'), 32))
  const authSha = crypto.createHash('sha256').update(auth).digest('hex')
  const id = Buffer.from(crypto.hkdfSync('sha256', tBuf, INVITE_SALT, Buffer.from('id', 'ascii'), 16)).toString('hex')
  return {
    listenerSeedHex: listenerSeed.toString('hex'),
    listenerPub,
    authHex: auth.toString('hex'),
    authB64u: b64uEncode(auth),
    authSha,
    id
  }
}

function decodeInvite (rawCode) {
  if (typeof rawCode !== 'string') {
    throw new InviteError('bad_format', 'invite code must be a string')
  }
  for (let i = 0; i < rawCode.length; i++) {
    if (rawCode.charCodeAt(i) > 0x7f) {
      throw new InviteError('bad_encoding', 'invite code contains non-ASCII characters')
    }
  }
  if (rawCode.length > INVITE_MAX_CODE_LEN) {
    throw new InviteError('too_long', `invite code exceeds ${INVITE_MAX_CODE_LEN} characters`)
  }
  const cleaned = rawCode.replace(/[ \t\r\n\v\f]+/g, '')
  if (cleaned.length > INVITE_MAX_CODE_LEN) {
    throw new InviteError('too_long', `invite code exceeds ${INVITE_MAX_CODE_LEN} characters`)
  }
  if (!cleaned.startsWith(INVITE_PREFIX)) {
    throw new InviteError('bad_prefix', `invite code must start with ${INVITE_PREFIX}`)
  }
  const rest = cleaned.slice(INVITE_PREFIX.length)
  const dot = rest.lastIndexOf('.')
  if (dot <= 0) {
    throw new InviteError('bad_format', 'invite code is missing checksum separator')
  }
  const body = rest.slice(0, dot)
  const chk = rest.slice(dot + 1)
  if (chk.length !== 6 || !B64URL_NOPAD_RE.test(chk)) {
    throw new InviteError('bad_format', 'invite checksum must be 6 base64url characters')
  }
  for (let i = 0; i < body.length; i++) {
    if (body.charCodeAt(i) > 0x7f) {
      throw new InviteError('bad_encoding', 'invite payload contains non-ASCII characters')
    }
  }
  const wantChk = b64uEncode(
    crypto.createHash('sha256').update(INVITE_PREFIX + body, 'ascii').digest().subarray(0, 4)
  )
  const chkBuf = Buffer.from(chk, 'ascii')
  const wantBuf = Buffer.from(wantChk, 'ascii')
  if (chkBuf.length !== wantBuf.length || !crypto.timingSafeEqual(chkBuf, wantBuf)) {
    throw new InviteError('bad_checksum', 'invite checksum mismatch')
  }
  let rawBytes
  try {
    rawBytes = b64uDecodeNoPad(body)
  } catch (e) {
    throw new InviteError('bad_encoding', `invalid base64url payload: ${e.message}`)
  }
  let jsonText
  try {
    jsonText = UTF8_STRICT.decode(rawBytes)
  } catch {
    throw new InviteError('bad_encoding', 'invite payload is not valid UTF-8')
  }
  const badIntKeys = new Set()
  const obj = parseStrictJson(jsonText, new Set(['v', 'e']), new Set(['v', 'e']), badIntKeys)
  if (!obj || typeof obj !== 'object' || Array.isArray(obj)) {
    throw new InviteError('bad_json', 'invite payload must be a JSON object')
  }
  if (
    !Object.prototype.hasOwnProperty.call(obj, 'v') ||
    badIntKeys.has('v') ||
    (typeof obj.v !== 'number' && typeof obj.v !== 'bigint') ||
    (typeof obj.v === 'number' && !Number.isSafeInteger(obj.v))
  ) {
    throw new InviteError('bad_field', 'missing or invalid invite version v')
  }
  if (obj.v !== 1) {
    throw new InviteError('unsupported_version', `unsupported invite version: ${String(obj.v)}`)
  }
  if (typeof obj.s !== 'string' || !HEX64_LOWER_RE.test(obj.s)) {
    throw new InviteError('bad_field', 'invalid server public key s')
  }
  if (typeof obj.t !== 'string' || obj.t.length !== 43) {
    throw new InviteError('bad_field', 'invalid invite secret t')
  }
  let tBuf
  try {
    tBuf = b64uDecodeNoPad(obj.t, 32)
  } catch (e) {
    throw new InviteError('bad_field', `invalid invite secret t: ${e.message}`)
  }
  if (badIntKeys.has('e') || typeof obj.e !== 'number' || !Number.isSafeInteger(obj.e) || obj.e < 1) {
    throw new InviteError('bad_field', 'invalid expiry e')
  }
  let nVal = null
  if (Object.prototype.hasOwnProperty.call(obj, 'n')) {
    if (typeof obj.n !== 'string') {
      throw new InviteError('bad_field', 'name hint must be a string')
    }
    if (hasLoneSurrogate(obj.n) || FORBIDDEN_TEXT_CHAR_RE.test(obj.n)) {
      throw new InviteError('bad_field', 'name hint must contain only printable non-control characters')
    }
    const charLen = [...obj.n].length
    if (charLen < 1 || charLen > INVITE_MAX_NAME_LEN || obj.n.replace(/^ +| +$/g, '').length === 0) {
      throw new InviteError('bad_field', 'name hint length out of bounds')
    }
    nVal = obj.n
  }
  let bVal = null
  if (Object.prototype.hasOwnProperty.call(obj, 'b')) {
    if (!Array.isArray(obj.b) || obj.b.length < 1 || obj.b.length > INVITE_MAX_BOOTSTRAP) {
      throw new InviteError('bad_field', 'invalid bootstrap list length')
    }
    if (!obj.b.every(validateBootstrapSpec)) {
      throw new InviteError('bad_field', 'invalid bootstrap entry')
    }
    bVal = obj.b
  }
  return {
    v: 1,
    s: obj.s,
    tB64u: obj.t,
    e: obj.e,
    n: nVal,
    b: bVal,
    payloadJson: jsonText,
    ...deriveInvite(tBuf)
  }
}

test('Appendix A golden vectors match DHT.keyPair and HKDF-SHA256 byte-for-byte', () => {
  const doc = JSON.parse(fs.readFileSync(VECTORS_PATH, 'utf8'))
  assert.equal(doc.version, 1)
  assert.equal(doc.prefix, INVITE_PREFIX)
  assert.equal(doc.salt, 'hermes-p2p-invite-v1')

  // RFC 8032 §7.1 #1 / hyperdht DHT.keyPair smoke check
  const smokeKp = DHT.keyPair(
    b4a.from('9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60', 'hex')
  )
  assert.equal(
    b4a.toString(smokeKp.publicKey, 'hex'),
    'd75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a'
  )

  assert.equal(doc.valid.length, 3)
  for (const vec of doc.valid) {
    const tBuf = Buffer.from(vec.input.t_hex, 'hex')
    const d = deriveInvite(tBuf)
    assert.equal(d.listenerSeedHex, vec.expected.listener_seed_hex, `${vec.name}: listener_seed_hex`)
    assert.equal(d.listenerPub, vec.expected.listener_public_key_hex, `${vec.name}: listener_public_key_hex`)
    assert.equal(d.authHex, vec.expected.auth_hex, `${vec.name}: auth_hex`)
    assert.equal(d.authB64u, vec.expected.auth_b64u, `${vec.name}: auth_b64u`)
    assert.equal(d.authSha, vec.expected.auth_sha256_hex, `${vec.name}: auth_sha256_hex`)
    assert.equal(d.id, vec.expected.id, `${vec.name}: id`)

    const dec = decodeInvite(vec.expected.code)
    assert.equal(dec.payloadJson, vec.expected.payload_json, `${vec.name}: payload_json`)
    assert.equal(dec.s, vec.input.s, `${vec.name}: s`)
    assert.equal(dec.tB64u, vec.input.t_b64u, `${vec.name}: t`)
    assert.equal(dec.e, vec.input.e, `${vec.name}: e`)
    assert.equal(dec.n, vec.input.n ?? null, `${vec.name}: n`)
    assert.deepEqual(dec.b, vec.input.b ?? null, `${vec.name}: b`)
    assert.equal(dec.id, vec.expected.id, `${vec.name}: decoded id`)
  }

  // Decode-only valid vectors
  assert.equal(doc.decode_only_valid.length, 2)
  for (const vec of doc.decode_only_valid) {
    const dec = decodeInvite(vec.code)
    assert.equal(dec.v, vec.expected.v, `${vec.name}: v`)
    assert.equal(dec.s, vec.expected.s, `${vec.name}: s`)
    assert.equal(dec.tB64u, vec.expected.t_b64u, `${vec.name}: t`)
    assert.equal(dec.e, vec.expected.e, `${vec.name}: e`)
    assert.equal(dec.n, vec.expected.n, `${vec.name}: n`)
    assert.deepEqual(dec.b, vec.expected.b, `${vec.name}: b`)
    assert.equal(dec.listenerSeedHex, vec.expected.listener_seed_hex, `${vec.name}: listener_seed_hex`)
    assert.equal(dec.listenerPub, vec.expected.listener_public_key_hex, `${vec.name}: listener_public_key_hex`)
    assert.equal(dec.authB64u, vec.expected.auth_b64u, `${vec.name}: auth_b64u`)
    assert.equal(dec.authSha, vec.expected.auth_sha256_hex, `${vec.name}: auth_sha256_hex`)
    assert.equal(dec.id, vec.expected.id, `${vec.name}: id`)
  }

  // Every invalid vector must reject with the exact canonical Hermes error class
  assert.ok(doc.invalid.length > 0)
  for (const inv of doc.invalid) {
    let threw = null
    try {
      decodeInvite(inv.code)
    } catch (e) {
      threw = e
    }
    assert.ok(threw instanceof InviteError, `${inv.name}: expected InviteError(${inv.error}), got ${threw}`)
    assert.equal(threw.code, inv.error, `${inv.name}: expected error ${inv.error}, got ${threw.code} (${threw.message})`)
  }
})

test('fixture p2p-invite-vectors.json matches pinned sha256', () => {
  const localBuf = fs.readFileSync(VECTORS_PATH)
  const localSha = crypto.createHash('sha256').update(localBuf).digest('hex')
  assert.equal(
    localSha,
    EXPECTED_VECTORS_SHA256,
    `core/tests/fixtures/p2p-invite-vectors.json sha256 drifted (got ${localSha}, expected ${EXPECTED_VECTORS_SHA256})`
  )
})

function isFile (p) {
  try { return fs.statSync(p).isFile() } catch { return false }
}

function hasEnv (env, name) {
  return Object.prototype.hasOwnProperty.call(env, name) && env[name] !== undefined
}

function resolveCanonicalVectorsPath (env = process.env) {
  if (hasEnv(env, 'HERMES_P2P_REPO')) {
    const dir = String(env.HERMES_P2P_REPO).trim()
    if (!dir) {
      return {
        action: 'fail',
        reason: 'HERMES_P2P_REPO is set but empty/whitespace-only (unset it to skip canonical vector comparison)'
      }
    }
    const candidate = path.join(dir, 'test', 'p2p-invite-vectors.json')
    if (!isFile(candidate)) {
      return {
        action: 'fail',
        reason: `HERMES_P2P_REPO is set (${dir}) but canonical vectors file is missing: ${candidate}`
      }
    }
    return { action: 'check', sourceLabel: 'HERMES_P2P_REPO', canonicalVectors: candidate }
  }

  if (hasEnv(env, 'HERMES_REPO')) {
    const dir = String(env.HERMES_REPO).trim()
    if (!dir) {
      return {
        action: 'fail',
        reason: 'HERMES_REPO is set but empty/whitespace-only (unset it to skip canonical vector comparison)'
      }
    }
    const candidate = path.join(dir, 'p2p-sidecar', 'test', 'p2p-invite-vectors.json')
    if (!isFile(candidate)) {
      return {
        action: 'fail',
        reason: `HERMES_REPO is set (${dir}) but canonical vectors file is missing: ${candidate}`
      }
    }
    return { action: 'check', sourceLabel: 'HERMES_REPO', canonicalVectors: candidate }
  }

  return { action: 'skip', reason: 'neither HERMES_P2P_REPO nor HERMES_REPO is set' }
}

test('canonical vectors resolver: explicit env vars never skip or fall back; skip only when absent', () => {
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-native-p2p-vec-resolve-'))
  try {
    // Absent -> skip.
    assert.equal(resolveCanonicalVectorsPath({}).action, 'skip')
    assert.equal(resolveCanonicalVectorsPath({ HERMES_P2P_REPO: undefined, HERMES_REPO: undefined }).action, 'skip')

    // Present empty/whitespace-only -> fail (never skip).
    assert.equal(resolveCanonicalVectorsPath({ HERMES_P2P_REPO: '' }).action, 'fail')
    assert.equal(resolveCanonicalVectorsPath({ HERMES_P2P_REPO: '   ' }).action, 'fail')
    assert.equal(resolveCanonicalVectorsPath({ HERMES_REPO: '' }).action, 'fail')
    assert.equal(resolveCanonicalVectorsPath({ HERMES_REPO: '   ' }).action, 'fail')

    // Missing paths -> fail.
    const missing = path.join(scratch, 'missing')
    assert.equal(resolveCanonicalVectorsPath({ HERMES_P2P_REPO: missing }).action, 'fail')
    assert.equal(resolveCanonicalVectorsPath({ HERMES_REPO: missing }).action, 'fail')

    // Valid standalone & legacy layouts.
    const standalone = path.join(scratch, 'hermes-p2p')
    fs.mkdirSync(path.join(standalone, 'test'), { recursive: true })
    const standaloneVec = path.join(standalone, 'test', 'p2p-invite-vectors.json')
    fs.writeFileSync(standaloneVec, '{}\n')

    const legacy = path.join(scratch, 'hermes')
    fs.mkdirSync(path.join(legacy, 'p2p-sidecar', 'test'), { recursive: true })
    const legacyVec = path.join(legacy, 'p2p-sidecar', 'test', 'p2p-invite-vectors.json')
    fs.writeFileSync(legacyVec, '{}\n')

    const standaloneRes = resolveCanonicalVectorsPath({ HERMES_P2P_REPO: standalone })
    assert.equal(standaloneRes.action, 'check')
    assert.equal(standaloneRes.sourceLabel, 'HERMES_P2P_REPO')
    assert.equal(standaloneRes.canonicalVectors, standaloneVec)

    const legacyRes = resolveCanonicalVectorsPath({ HERMES_REPO: legacy })
    assert.equal(legacyRes.action, 'check')
    assert.equal(legacyRes.sourceLabel, 'HERMES_REPO')
    assert.equal(legacyRes.canonicalVectors, legacyVec)

    // Both valid -> prefers HERMES_P2P_REPO.
    const bothRes = resolveCanonicalVectorsPath({ HERMES_P2P_REPO: standalone, HERMES_REPO: legacy })
    assert.equal(bothRes.action, 'check')
    assert.equal(bothRes.sourceLabel, 'HERMES_P2P_REPO')

    // Blank or invalid HERMES_P2P_REPO with valid HERMES_REPO -> MUST fail (never fall back).
    assert.equal(resolveCanonicalVectorsPath({ HERMES_P2P_REPO: '', HERMES_REPO: legacy }).action, 'fail')
    assert.equal(resolveCanonicalVectorsPath({ HERMES_P2P_REPO: '   ', HERMES_REPO: legacy }).action, 'fail')
    assert.equal(resolveCanonicalVectorsPath({ HERMES_P2P_REPO: legacy, HERMES_REPO: legacy }).action, 'fail')
  } finally {
    fs.rmSync(scratch, { recursive: true, force: true })
  }
})

test('fixture p2p-invite-vectors.json is byte-identical to HERMES_P2P_REPO (or deprecated HERMES_REPO) copy when set', (t) => {
  const res = resolveCanonicalVectorsPath(process.env)
  if (res.action === 'fail') {
    assert.fail(res.reason)
  }
  if (res.action === 'skip') {
    t.skip(res.reason)
    return
  }
  const localBuf = fs.readFileSync(VECTORS_PATH)
  const canonicalBuf = fs.readFileSync(res.canonicalVectors)
  assert.ok(
    localBuf.equals(canonicalBuf),
    `core/tests/fixtures/p2p-invite-vectors.json differs from ${res.sourceLabel} copy (${res.canonicalVectors})`
  )
})

test('fixture p2p-pairing-link-vectors.json matches pinned sha256', () => {
  const localBuf = fs.readFileSync(LINK_VECTORS_PATH)
  const localSha = crypto.createHash('sha256').update(localBuf).digest('hex')
  assert.equal(
    localSha,
    EXPECTED_LINK_VECTORS_SHA256,
    `core/tests/fixtures/p2p-pairing-link-vectors.json sha256 drifted (got ${localSha}, expected ${EXPECTED_LINK_VECTORS_SHA256})`
  )
})

function resolveCanonicalLinkVectorsPath (env = process.env) {
  if (hasEnv(env, 'HERMES_P2P_REPO')) {
    const dir = String(env.HERMES_P2P_REPO).trim()
    if (!dir) {
      return {
        action: 'fail',
        reason: 'HERMES_P2P_REPO is set but empty/whitespace-only (unset it to skip canonical link vector comparison)'
      }
    }
    const candidate = path.join(dir, 'test', 'p2p-pairing-link-vectors.json')
    if (!isFile(candidate)) {
      return {
        action: 'fail',
        reason: `HERMES_P2P_REPO is set (${dir}) but canonical link vectors file is missing: ${candidate}`
      }
    }
    return { action: 'check', sourceLabel: 'HERMES_P2P_REPO', canonicalVectors: candidate }
  }

  return { action: 'skip', reason: 'HERMES_P2P_REPO is not set' }
}

test('canonical link vectors resolver: explicit HERMES_P2P_REPO never skips; skips only when absent', () => {
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-native-p2p-link-vec-resolve-'))
  try {
    // Absent -> skip.
    assert.equal(resolveCanonicalLinkVectorsPath({}).action, 'skip')
    assert.equal(resolveCanonicalLinkVectorsPath({ HERMES_P2P_REPO: undefined }).action, 'skip')

    // Present empty/whitespace-only -> fail (never skip).
    assert.equal(resolveCanonicalLinkVectorsPath({ HERMES_P2P_REPO: '' }).action, 'fail')
    assert.equal(resolveCanonicalLinkVectorsPath({ HERMES_P2P_REPO: '   ' }).action, 'fail')

    // Missing path or checkout lacking test/p2p-pairing-link-vectors.json -> fail.
    const missing = path.join(scratch, 'missing')
    assert.equal(resolveCanonicalLinkVectorsPath({ HERMES_P2P_REPO: missing }).action, 'fail')

    const incomplete = path.join(scratch, 'incomplete')
    fs.mkdirSync(path.join(incomplete, 'test'), { recursive: true })
    assert.equal(resolveCanonicalLinkVectorsPath({ HERMES_P2P_REPO: incomplete }).action, 'fail')

    // Valid standalone checkout -> check.
    const standalone = path.join(scratch, 'hermes-p2p')
    fs.mkdirSync(path.join(standalone, 'test'), { recursive: true })
    const standaloneVec = path.join(standalone, 'test', 'p2p-pairing-link-vectors.json')
    fs.writeFileSync(standaloneVec, '{}\n')

    const res = resolveCanonicalLinkVectorsPath({ HERMES_P2P_REPO: standalone })
    assert.equal(res.action, 'check')
    assert.equal(res.sourceLabel, 'HERMES_P2P_REPO')
    assert.equal(res.canonicalVectors, standaloneVec)
  } finally {
    fs.rmSync(scratch, { recursive: true, force: true })
  }
})

test('fixture p2p-pairing-link-vectors.json is byte-identical to HERMES_P2P_REPO copy when set', (t) => {
  const res = resolveCanonicalLinkVectorsPath(process.env)
  if (res.action === 'fail') {
    assert.fail(res.reason)
  }
  if (res.action === 'skip') {
    t.skip(res.reason)
    return
  }
  const localBuf = fs.readFileSync(LINK_VECTORS_PATH)
  const canonicalBuf = fs.readFileSync(res.canonicalVectors)
  assert.ok(
    localBuf.equals(canonicalBuf),
    `core/tests/fixtures/p2p-pairing-link-vectors.json differs from ${res.sourceLabel} copy (${res.canonicalVectors})`
  )
  const canonicalSha = crypto.createHash('sha256').update(canonicalBuf).digest('hex')
  assert.equal(
    canonicalSha,
    EXPECTED_LINK_VECTORS_SHA256,
    `${res.canonicalVectors} sha256 drifted (got ${canonicalSha}, expected ${EXPECTED_LINK_VECTORS_SHA256})`
  )
})

test('binary IPC framing round-trips across arbitrary splits and enforces bounds', () => {
  const frames = [
    encodeControl({ op: 'ready', proto: 1 }),
    encodeFrame(FrameType.DATA, 42, b4a.from('hello world', 'utf8')),
    encodeWindowUpdate(42, 65536),
    encodeEof(42),
    encodeReset(99, 'boom')
  ]
  const joined = b4a.concat(frames)
  const dec = new FrameDecoder()
  const out = []
  for (let i = 0; i < joined.byteLength; i += 3) {
    out.push(...dec.push(joined.subarray(i, Math.min(i + 3, joined.byteLength))))
  }
  assert.equal(out.length, 5)
  assert.equal(out[0].type, FrameType.CONTROL)
  assert.equal(out[0].streamId, 0)
  assert.deepEqual(JSON.parse(b4a.toString(out[0].payload, 'utf8')), { op: 'ready', proto: 1 })
  assert.equal(out[1].type, FrameType.DATA)
  assert.equal(out[1].streamId, 42)
  assert.equal(b4a.toString(out[1].payload, 'utf8'), 'hello world')
  assert.equal(out[2].type, FrameType.WINDOW_UPDATE)
  assert.equal(readU32BE(out[2].payload, 0), 65536)
  assert.equal(out[3].type, FrameType.EOF)
  assert.equal(out[4].type, FrameType.RESET)
  assert.equal(b4a.toString(out[4].payload, 'utf8'), 'boom')

  // Reject > 64 KiB payload
  assert.throws(() => encodeFrame(FrameType.DATA, 1, b4a.alloc(MAX_FRAME_PAYLOAD + 1)))

  // Reject bad header on decode
  const badHdr = b4a.alloc(9)
  badHdr[0] = FrameType.DATA
  badHdr[4] = 1
  badHdr[6] = 1 // 65536
  badHdr[8] = 1 // 65537 > MAX_FRAME_PAYLOAD
  assert.throws(() => new FrameDecoder().push(badHdr))
})

test('bootstrap grammar, error classification, and secret redaction', () => {
  assert.equal(validateBootstrapSpec('127.0.0.1:49737'), true)
  assert.equal(validateBootstrapSpec('88.99.3.86@node1.hyperdht.org:49737'), true)
  assert.equal(validateBootstrapSpec('bad host:49737'), false)
  assert.equal(validateBootstrapSpec('127.0.0.\u0661:49737'), false)
  assert.equal(validateBootstrapSpec('1\u06627.0.0.1@node1.hyperdht.org:49737'), false)
  assert.equal(validateBootstrapSpec('127.0.0.1:0'), false)
  assert.equal(validateBootstrapSpec('127.0.0.1:70000'), false)
  assert.equal(validateBootstrapList([]), false)
  assert.equal(validateBootstrapList(['127.0.0.1:49737']), true)

  assert.equal(classifyDialError(Object.assign(new Error('not found'), { code: 'PEER_NOT_FOUND' })).code, 'PEER_NOT_FOUND')
  assert.equal(classifyDialError(Object.assign(new Error('rejected'), { code: 'PEER_CONNECTION_FAILED' })).code, 'PEER_CONNECTION_FAILED')
  assert.equal(classifyDialError(Object.assign(new Error('rpc timed out'), { code: 'REQUEST_TIMEOUT' })).code, 'TIMEOUT')
  assert.equal(classifyDialError(Object.assign(new Error('suspended'), { code: 'SUSPENDED' })).code, 'SUSPENDED')
  assert.equal(classifyDialError(Object.assign(new Error('io suspended'), { code: 'IO_SUSPENDED' })).code, 'SUSPENDED')

  const secret = 'ab'.repeat(32)
  assert.ok(!sanitiseErrorMessage(new Error(`failed for ${secret}`)).includes(secret))
})

test('classifyDialError maps HyperDHT holepunch & busy errors to distinct transport codes', () => {
  const cases = [
    [{ code: 'HOLEPUNCH_ABORTED', message: 'HOLEPUNCH_ABORTED: random punch throttled' }, 'HOLEPUNCH_ABORTED', true],
    [{ code: 'HOLEPUNCH_PROBE_TIMEOUT', message: 'Holepunch probe timed out' }, 'HOLEPUNCH_PROBE_TIMEOUT', true],
    [{ code: 'PEER_BUSY', message: 'Peer busy' }, 'PEER_BUSY', true],
    [{ code: 'REMOTE_ABORTED', message: 'Remote aborted with error code 3' }, 'PEER_BUSY', true],
    [{ code: 'REMOTE_ABORTED', message: 'Remote aborted with error code 1' }, 'PEER_CONNECTION_FAILED', false],
    [{ code: 'HOLEPUNCH_DOUBLE_RANDOMIZED_NATS', message: 'Both sides behind symmetric NAT' }, 'HOLEPUNCH_DOUBLE_RANDOMIZED_NATS', false],
    [{ code: 'CANNOT_HOLEPUNCH', message: 'Cannot holepunch' }, 'HOLEPUNCH_FAILED', false],
    [{ code: 'REMOTE_NOT_HOLEPUNCHABLE', message: 'Remote is not holepunchable' }, 'HOLEPUNCH_FAILED', false],
    [{ code: 'REMOTE_NOT_HOLEPUNCHING', message: 'Remote is not holepunching' }, 'HOLEPUNCH_FAILED', false],
    [{ code: 'HOLEPUNCH_INVALID', message: 'Invalid holepunch' }, 'HOLEPUNCH_FAILED', false],
    [{ code: 'BAD_HOLEPUNCH_REPLY', message: 'Bad holepunch reply' }, 'HOLEPUNCH_FAILED', false],
    [{ code: 'RELAY_ABORTED', message: 'Relay aborted' }, 'HOLEPUNCH_FAILED', false],
    [{ code: 'SERVER_INCOMPATIBLE', message: 'Incompatible server' }, 'SERVER_INCOMPATIBLE', false],
    [{ code: 'EHOSTUNREACH', message: 'Host unreachable' }, 'DHT_UNAVAILABLE', false]
  ]

  for (const [input, expectedCode, expectedRetryable] of cases) {
    const err = Object.assign(new Error(input.message), { code: input.code })
    const got = classifyDialError(err)
    assert.equal(got.code, expectedCode, `code mismatch for ${input.code}: ${input.message}`)
    assert.equal(isPunchRetryableCode(got.code), expectedRetryable, `retryable mismatch for ${expectedCode}`)
  }
})

test('isNonFatalDhtRejection matches only DHTError REQUEST_DESTROYED and IO_SUSPENDED', () => {
  const mk = (name, code) => Object.assign(new Error(code), { name, code })
  assert.equal(isNonFatalDhtRejection(mk('DHTError', 'REQUEST_DESTROYED')), true)
  assert.equal(isNonFatalDhtRejection(mk('DHTError', 'IO_SUSPENDED')), true)
  assert.equal(isNonFatalDhtRejection(mk('DHTError', 'REQUEST_TIMEOUT')), false)
  assert.equal(isNonFatalDhtRejection(mk('DHTError', 'PEER_NOT_FOUND')), false)
  assert.equal(isNonFatalDhtRejection(mk('Error', 'REQUEST_DESTROYED')), false)
  assert.equal(isNonFatalDhtRejection(mk('Error', 'IO_SUSPENDED')), false)
  assert.equal(isNonFatalDhtRejection(new Error('boom')), false)
  assert.equal(isNonFatalDhtRejection(null), false)
  assert.equal(isNonFatalDhtRejection(undefined), false)
})

test('createKeepaliveResponseParser handles 200 heartbeats, 5xx retryable, 4xx/empty unsupported, and bad framing', () => {
  assert.ok(KEEPALIVE_HTTP_REQUEST.startsWith('GET /_hermes-p2p/v1/keepalive HTTP/1.1\r\n'))
  assert.ok(KEEPALIVE_HTTP_REQUEST.includes('Connection: close\r\n'))

  const run = (wire, byteByByte = false) => {
    const out = { heartbeats: 0, unsup: [], retry: [], ended: [] }
    const p = createKeepaliveResponseParser({
      onHeartbeat: () => { out.heartbeats += 1 },
      onUnsupported: (c) => { out.unsup.push(c) },
      onRetryable: (c) => { out.retry.push(c) },
      onEnd: (c) => { out.ended.push(c) }
    })
    const buf = b4a.from(wire, 'ascii')
    if (byteByByte) {
      for (let i = 0; i < buf.byteLength; i++) p.push(buf.subarray(i, i + 1))
    } else {
      p.push(buf)
    }
    return { ...out, p }
  }

  // Chunked 200 + multiple heartbeats byte-by-byte fires onHeartbeat for EVERY full chunk (payload + CRLF).
  const okChunked = run('HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nok\n\r\n3\r\nok\n\r\n', true)
  assert.equal(okChunked.heartbeats, 2)
  assert.equal(okChunked.p.heartbeatCount, 2)
  assert.deepEqual(okChunked.unsup, [])
  assert.deepEqual(okChunked.retry, [])
  assert.equal(okChunked.p.sawHeartbeat, true)

  // Clean chunked EOF (0\r\n\r\n) after heartbeats triggers onEnd (not unsupported).
  const okChunkedEnd = run('HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nok\n\r\n0\r\n\r\n', true)
  assert.equal(okChunkedEnd.heartbeats, 1)
  assert.deepEqual(okChunkedEnd.unsup, [])
  assert.deepEqual(okChunkedEnd.ended, ['EOF'])

  // Malformed framing AFTER a confirmed heartbeat is retryable (does not mark server unsupported).
  const badAfterHb = run('HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nok\n\r\nZZZ\r\n', false)
  assert.equal(badAfterHb.heartbeats, 1)
  assert.deepEqual(badAfterHb.unsup, [])
  assert.deepEqual(badAfterHb.retry, ['BAD_HTTP_RESPONSE'])

  // Partial chunked responses (size line only, partial payload, missing/incomplete CRLF) must NOT confirm heartbeat.
  for (const partial of [
    'HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n',
    'HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nok',
    'HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nok\n',
    'HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nok\n\r'
  ]) {
    const r = run(partial, false)
    assert.equal(r.heartbeats, 0, `partial chunk must not confirm heartbeat: ${JSON.stringify(partial)}`)
    assert.deepEqual(r.unsup, [])
    assert.equal(r.p.sawHeartbeat, false)
  }
  // Invalid chunk trailer after payload -> BAD_HTTP_RESPONSE without firing onHeartbeat.
  const badTrailer = run('HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nok\nXX', false)
  assert.equal(badTrailer.heartbeats, 0)
  assert.deepEqual(badTrailer.unsup, ['BAD_HTTP_RESPONSE'])

  // Chunk-size line with >16-byte chunk extension in one buffer and byte-by-byte must NOT truncate.
  const extWire = 'HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3;ext=123456789012\r\nok\n\r\n'
  const extSingle = run(extWire, false)
  assert.equal(extSingle.heartbeats, 1)
  assert.deepEqual(extSingle.unsup, [])
  const extSplit = run(extWire, true)
  assert.equal(extSplit.heartbeats, 1)
  assert.deepEqual(extSplit.unsup, [])
  // Oversized chunk-size line (>256 bytes) -> BAD_HTTP_RESPONSE.
  assert.deepEqual(
    run(`HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3;ext=${'a'.repeat(260)}\r\nok\n\r\n`).unsup,
    ['BAD_HTTP_RESPONSE']
  )

  // Raw non-chunked 200 + body byte fires onHeartbeat.
  const okRaw = run('HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nok\n')
  assert.equal(okRaw.heartbeats, 1)

  // Empty chunked 200 (0\r\n\r\n) and Content-Length: 0 -> unsupported without ever firing onHeartbeat.
  const emptyChunk = run('HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n', true)
  assert.equal(emptyChunk.heartbeats, 0)
  assert.deepEqual(emptyChunk.unsup, ['NO_HEARTBEAT'])
  assert.deepEqual(run('HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n').unsup, ['NO_HEARTBEAT'])

  // 403/404/405 -> unsupported; 503/500 -> transient retryable (NOT unsupported).
  assert.deepEqual(run('HTTP/1.1 403 Forbidden\r\n\r\n').unsup, ['HTTP_403'])
  assert.deepEqual(run('HTTP/1.1 404 Not Found\r\n\r\n').unsup, ['HTTP_404'])
  assert.deepEqual(run('HTTP/1.1 405 Method Not Allowed\r\n\r\n').unsup, ['HTTP_405'])
  const s503 = run('HTTP/1.1 503 Service Unavailable\r\n\r\n')
  assert.deepEqual(s503.unsup, [])
  assert.deepEqual(s503.retry, ['HTTP_503'])

  // Non-HTTP, malformed status, and >1 KiB header -> BAD_HTTP_RESPONSE.
  assert.deepEqual(run('GET /_hermes-p2p/v1/keepalive HTTP/1.1\r\n').unsup, ['BAD_HTTP_RESPONSE'])
  assert.deepEqual(run('HTTP/1.1 2000 OK\r\n\r\n').unsup, ['BAD_HTTP_RESPONSE'])
  assert.deepEqual(run(`HTTP/1.1 200 OK\r\nX-Pad: ${'a'.repeat(1100)}\r\n\r\n`).unsup, ['BAD_HTTP_RESPONSE'])

  // Diagnostic helpers only accept validated 8-hex aliases and never leak addresses or secrets.
  assert.equal(gatewayIdPrefix('00263722-1111-2222-3333-444455556666'), '00263722')
  assert.equal(gatewayIdPrefix('f7cabb28'), 'f7cabb28')
  assert.equal(gatewayIdPrefix('192.168.1.50:49737'), '')
  assert.equal(gatewayIdPrefix('Bearer12'), '')
  assert.equal(gatewayIdPrefix('a'.repeat(64)), '')
  assert.equal(gatewayIdPrefix('00263722.192.0.2.10'), '')
  assert.equal(sanitiseDiagCode('holepunch_aborted'), 'HOLEPUNCH_ABORTED')
  assert.equal(extractDiagnosticErrorCode(Object.assign(new Error('x'), { code: 'REMOTE_ABORTED' }), { code: 'PEER_BUSY' }), 'PEER_BUSY')
})
