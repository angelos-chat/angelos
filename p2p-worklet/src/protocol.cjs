// Versioned binary IPC framing & error classification for the Bare Kit P2P worklet.
// Must match `core/src/p2p/framing.rs` byte-for-byte. Uses `b4a` only (no Node-only APIs)
// so it runs identically in Bare (V8 / QuickJS) and Node.js.

'use strict'

const b4a = require('b4a')

const IPC_PROTOCOL_VERSION = 1
const FRAME_HEADER_LEN = 9
const MAX_FRAME_PAYLOAD = 64 * 1024 // 64 KiB
const INITIAL_STREAM_WINDOW = 256 * 1024 // 256 KiB
const WINDOW_REFILL_THRESHOLD = 64 * 1024 // 64 KiB
const GLOBAL_WORKLET_BUFFER_CAP = 8 * 1024 * 1024 // 8 MiB

const FrameType = Object.freeze({
  CONTROL: 0x01,
  DATA: 0x02,
  EOF: 0x03,
  RESET: 0x04,
  WINDOW_UPDATE: 0x05
})

const DEFAULT_BOOTSTRAP = Object.freeze([
  '88.99.3.86@node1.hyperdht.org:49737',
  '142.93.90.113@node2.hyperdht.org:49737',
  '138.68.147.8@node3.hyperdht.org:49737'
])

const IPV4_RE = /^(?:(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])\.){3}(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])$/
const HOST_RE = /^[A-Za-z0-9](?:[A-Za-z0-9.-]{0,251}[A-Za-z0-9])?$/
const HEX64_RE = /^[0-9a-f]{64}$/

function isHex64 (s) {
  return typeof s === 'string' && HEX64_RE.test(s)
}

function validateBootstrapSpec (spec) {
  if (typeof spec !== 'string' || !spec || /[\s\x00-\x1f\x7f]/.test(spec)) {
    return false
  }
  const colon = spec.lastIndexOf(':')
  if (colon <= 0 || colon === spec.length - 1) return false
  const hostPart = spec.slice(0, colon)
  const portStr = spec.slice(colon + 1)
  if (!/^[0-9]{1,5}$/.test(portStr)) return false
  const port = Number(portStr)
  if (port < 1 || port > 65535) return false
  if (hostPart.includes('@')) {
    const parts = hostPart.split('@')
    if (parts.length !== 2) return false
    return IPV4_RE.test(parts[0]) && HOST_RE.test(parts[1])
  }
  return IPV4_RE.test(hostPart) || HOST_RE.test(hostPart)
}

function parseBootstrapNode (spec) {
  if (!validateBootstrapSpec(spec)) {
    throw new Error(`invalid bootstrap spec: ${spec}`)
  }
  const s = spec.trim()
  const colon = s.lastIndexOf(':')
  const host = s.slice(0, colon)
  const port = Number(s.slice(colon + 1))
  return { host, port }
}

function validateBootstrapList (list) {
  if (!Array.isArray(list) || list.length === 0 || list.length > 8) return false
  return list.every(validateBootstrapSpec)
}

function writeU32BE (buf, offset, value) {
  buf[offset] = (value >>> 24) & 0xff
  buf[offset + 1] = (value >>> 16) & 0xff
  buf[offset + 2] = (value >>> 8) & 0xff
  buf[offset + 3] = value & 0xff
}

function readU32BE (buf, offset) {
  return (
    ((buf[offset] << 24) >>> 0) |
    (buf[offset + 1] << 16) |
    (buf[offset + 2] << 8) |
    buf[offset + 3]
  ) >>> 0
}

function encodeFrame (type, streamId, payload = null) {
  const data = payload ? (b4a.isBuffer(payload) ? payload : b4a.from(payload)) : b4a.alloc(0)
  const len = data.byteLength
  if (len > MAX_FRAME_PAYLOAD) {
    throw new Error(`IPC frame payload ${len} exceeds max ${MAX_FRAME_PAYLOAD}`)
  }
  if (type === FrameType.CONTROL && streamId !== 0) {
    throw new Error('CONTROL frame must use stream_id 0')
  }
  if (type !== FrameType.CONTROL && streamId === 0) {
    throw new Error(`Frame type ${type} must use stream_id > 0`)
  }
  if (type === FrameType.EOF && len !== 0) {
    throw new Error('EOF frame must have empty payload')
  }
  if (type === FrameType.WINDOW_UPDATE && len !== 4) {
    throw new Error('WINDOW_UPDATE frame must have 4-byte payload')
  }

  const out = b4a.allocUnsafe(FRAME_HEADER_LEN + len)
  out[0] = type
  writeU32BE(out, 1, streamId)
  writeU32BE(out, 5, len)
  if (len > 0) b4a.copy(data, out, FRAME_HEADER_LEN)
  return out
}

function encodeControl (obj) {
  return encodeFrame(FrameType.CONTROL, 0, b4a.from(JSON.stringify(obj), 'utf8'))
}

function encodeWindowUpdate (streamId, delta) {
  const payload = b4a.allocUnsafe(4)
  writeU32BE(payload, 0, delta >>> 0)
  return encodeFrame(FrameType.WINDOW_UPDATE, streamId, payload)
}

function encodeEof (streamId) {
  return encodeFrame(FrameType.EOF, streamId, null)
}

function encodeReset (streamId, reason = '') {
  const raw = b4a.from(String(reason || ''), 'utf8')
  const payload = raw.byteLength > 512 ? raw.subarray(0, 512) : raw
  return encodeFrame(FrameType.RESET, streamId, payload)
}

class FrameDecoder {
  constructor () {
    this._chunks = []
    this._totalLen = 0
  }

  push (chunk) {
    if (!chunk || chunk.byteLength === 0) return []
    const buf = b4a.isBuffer(chunk) ? chunk : b4a.from(chunk)
    if (this._totalLen + buf.byteLength > GLOBAL_WORKLET_BUFFER_CAP + MAX_FRAME_PAYLOAD) {
      throw new Error('P2P IPC decoder buffer exceeded cap')
    }
    this._chunks.push(buf)
    this._totalLen += buf.byteLength

    const frames = []
    while (this._totalLen >= FRAME_HEADER_LEN) {
      const joined = this._chunks.length === 1 ? this._chunks[0] : b4a.concat(this._chunks, this._totalLen)
      this._chunks = [joined]

      const type = joined[0]
      if (type < FrameType.CONTROL || type > FrameType.WINDOW_UPDATE) {
        throw new Error(`unknown P2P IPC frame type 0x${type.toString(16)}`)
      }
      const streamId = readU32BE(joined, 1)
      const len = readU32BE(joined, 5)
      if (len > MAX_FRAME_PAYLOAD) {
        throw new Error(`P2P IPC frame length ${len} exceeds max ${MAX_FRAME_PAYLOAD}`)
      }
      if (type === FrameType.CONTROL && streamId !== 0) {
        throw new Error('CONTROL frame received with non-zero stream_id')
      }
      if (type !== FrameType.CONTROL && streamId === 0) {
        throw new Error(`frame type ${type} received with stream_id 0`)
      }
      if (type === FrameType.EOF && len !== 0) {
        throw new Error(`EOF frame received with length ${len}`)
      }
      if (type === FrameType.WINDOW_UPDATE && len !== 4) {
        throw new Error(`WINDOW_UPDATE frame received with length ${len}`)
      }

      const needed = FRAME_HEADER_LEN + len
      if (joined.byteLength < needed) break

      const payload = b4a.from(joined.subarray(FRAME_HEADER_LEN, needed))
      const rest = joined.subarray(needed)
      if (rest.byteLength > 0) {
        this._chunks = [rest]
        this._totalLen = rest.byteLength
      } else {
        this._chunks = []
        this._totalLen = 0
      }

      frames.push({ type, streamId, payload })
    }
    return frames
  }
}

function sanitiseErrorMessage (err) {
  const raw = err && typeof err.message === 'string' ? err.message : String(err || 'unknown error')
  // Strip any 64-hex secrets that might accidentally appear in an error string and cap length.
  return raw
    .replace(/\b[0-9a-fA-F]{64}\b/g, '<hex64>')
    .replace(/[\r\n\t]+/g, ' ')
    .trim()
    .slice(0, 240)
}

function sanitiseDiagCode (raw) {
  if (typeof raw !== 'string') return null
  const upper = raw.trim().toUpperCase().replace(/[^A-Z0-9_]/g, '_').replace(/^_+|_+$/g, '').slice(0, 48)
  return upper || null
}

function sanitiseDiagToken (raw) {
  if (typeof raw !== 'string') return null
  const lower = raw.trim().toLowerCase().replace(/[^a-z0-9_-]/g, '_').replace(/^_+|_+$/g, '').slice(0, 32)
  return lower || null
}

function firewallLabel (fw) {
  if (typeof fw !== 'number' || !Number.isFinite(fw)) return null
  if (fw === 1) return 'open'
  if (fw === 2) return 'consistent'
  if (fw >= 3) return 'random'
  return 'unknown'
}

const GW_HEX8_RE = /^([0-9a-fA-F]{8})(?:-|$)/

function gatewayIdPrefix (gatewayId) {
  if (typeof gatewayId !== 'string') return ''
  const m = GW_HEX8_RE.exec(gatewayId.trim())
  return m ? m[1].toLowerCase() : ''
}

function extractDiagnosticErrorCode (err, classified) {
  if (classified && classified.code === 'PEER_BUSY') return 'PEER_BUSY'
  return (err && typeof err.code === 'string' && sanitiseDiagCode(err.code)) ||
    sanitiseDiagCode(classified && classified.code) || 'UNKNOWN'
}

const KEEPALIVE_HTTP_REQUEST =
  'GET /_hermes-p2p/v1/keepalive HTTP/1.1\r\nHost: hermes-p2p.invalid\r\nAccept: */*\r\nConnection: close\r\n\r\n'
const KEEPALIVE_MAX_HEADER_BYTES = 1024
const KEEPALIVE_MAX_CHUNK_LINE_BYTES = 256
const HEADER_END = b4a.from('\r\n\r\n', 'ascii')

// Minimal HTTP/1.1 response parser for `GET /_hermes-p2p/v1/keepalive`.
// Buffers up to `\r\n\r\n` (1 KiB cap), splits 5xx (retryable) vs non-200 (unsupported),
// requires a full non-empty chunk (size + payload + CRLF) for chunked responses or >=1 body
// byte for non-chunked responses for every heartbeat, and continues parsing subsequent
// heartbeats for the lifetime of the stream so the anchor watchdog can measure continuous
// liveness.
function createKeepaliveResponseParser ({ onHeartbeat, onUnsupported, onRetryable, onEnd = null }) {
  let phase = 'headers' // 'headers' | 'body' | 'done'
  let headBuf = b4a.alloc(0)
  let chunked = false
  let chunkState = 'size' // 'size' | 'data' | 'cr' | 'lf'
  let chunkLine = ''
  let chunkRemaining = 0
  let sawHeartbeat = false
  let heartbeatCount = 0

  const finish = (cb, arg) => {
    if (phase === 'done') return
    phase = 'done'
    headBuf = b4a.alloc(0)
    chunkLine = ''
    if (cb) cb(arg)
  }

  const badFraming = () => {
    // Malformed framing before the first heartbeat indicates an incompatible endpoint;
    // corrupted framing after confirmed heartbeats is a transient stream error.
    finish(sawHeartbeat ? onRetryable : onUnsupported, 'BAD_HTTP_RESPONSE')
  }

  const feedBody = (buf) => {
    if (phase !== 'body' || !buf || buf.byteLength === 0) return
    if (!chunked) {
      sawHeartbeat = true
      heartbeatCount += 1
      onHeartbeat()
      return
    }
    let i = 0
    while (i < buf.byteLength && phase === 'body') {
      if (chunkState === 'size') {
        const room = KEEPALIVE_MAX_CHUNK_LINE_BYTES + 2 - chunkLine.length
        const take = Math.min(buf.byteLength - i, room)
        const prevLen = chunkLine.length
        chunkLine += b4a.toString(buf.subarray(i, i + take), 'latin1')
        const crlf = chunkLine.indexOf('\r\n')
        if (crlf === -1) {
          if (
            chunkLine.length > KEEPALIVE_MAX_CHUNK_LINE_BYTES &&
            !(chunkLine.length === KEEPALIVE_MAX_CHUNK_LINE_BYTES + 1 && chunkLine.endsWith('\r'))
          ) {
            return badFraming()
          }
          return
        }
        i += (crlf + 2) - prevLen
        const line = chunkLine.slice(0, crlf)
        chunkLine = ''
        if (/[\r\n]/.test(line)) return badFraming()
        const sizeHex = line.split(';')[0].trim()
        if (!/^[0-9a-fA-F]{1,16}$/.test(sizeHex)) return badFraming()
        const chunkSize = Number.parseInt(sizeHex, 16)
        if (!Number.isSafeInteger(chunkSize)) return badFraming()
        if (chunkSize === 0) {
          if (!sawHeartbeat) return finish(onUnsupported, 'NO_HEARTBEAT')
          return finish(onEnd, 'EOF')
        }
        chunkRemaining = chunkSize
        chunkState = 'data'
      } else if (chunkState === 'data') {
        const consume = Math.min(chunkRemaining, buf.byteLength - i)
        chunkRemaining -= consume
        i += consume
        if (chunkRemaining === 0) chunkState = 'cr'
      } else if (chunkState === 'cr') {
        if (buf[i] !== 0x0d) return badFraming()
        i += 1
        chunkState = 'lf'
      } else if (chunkState === 'lf') {
        if (buf[i] !== 0x0a) return badFraming()
        i += 1
        chunkState = 'size'
        sawHeartbeat = true
        heartbeatCount += 1
        onHeartbeat()
      }
    }
  }

  const push = (chunk) => {
    if (phase === 'done' || !chunk || chunk.byteLength === 0) return
    const buf = b4a.isBuffer(chunk) ? chunk : b4a.from(chunk)
    if (phase === 'body') return feedBody(buf)
    headBuf = headBuf.byteLength > 0 ? b4a.concat([headBuf, buf]) : buf
    const endIdx = b4a.indexOf(headBuf, HEADER_END)
    if (endIdx === -1) {
      if (headBuf.byteLength > KEEPALIVE_MAX_HEADER_BYTES ||
        (headBuf.byteLength >= 5 && b4a.toString(headBuf.subarray(0, 5), 'latin1') !== 'HTTP/')) {
        finish(onUnsupported, 'BAD_HTTP_RESPONSE')
      }
      return
    }
    if (endIdx > KEEPALIVE_MAX_HEADER_BYTES) return finish(onUnsupported, 'BAD_HTTP_RESPONSE')
    const headStr = b4a.toString(headBuf.subarray(0, endIdx), 'latin1')
    const rest = headBuf.subarray(endIdx + 4)
    headBuf = b4a.alloc(0)
    const m = /^HTTP\/1\.[01] (\d{3})(?:[ \t][^\r\n]*)?(?:\r\n|$)/.exec(headStr)
    if (!m) return finish(onUnsupported, 'BAD_HTTP_RESPONSE')
    const status = Number(m[1])
    if (status >= 500 && status <= 599) return finish(onRetryable, `HTTP_${status}`)
    if (status !== 200) return finish(onUnsupported, `HTTP_${status}`)
    chunked = /\r\ntransfer-encoding\s*:[^\r\n]*\bchunked\b/i.test(headStr)
    if (!chunked && /\r\ncontent-length\s*:\s*0\s*(?:\r\n|$)/i.test(headStr)) {
      return finish(onUnsupported, 'NO_HEARTBEAT')
    }
    phase = 'body'
    if (rest.byteLength > 0) feedBody(rest)
  }

  return {
    push,
    abort () { phase = 'done'; headBuf = b4a.alloc(0); chunkLine = '' },
    get headersDone () { return phase !== 'headers' },
    get sawHeartbeat () { return sawHeartbeat },
    get heartbeatCount () { return heartbeatCount },
    get done () { return phase === 'done' }
  }
}

const HOLEPUNCH_RETRYABLE_CODES = new Set([
  'HOLEPUNCH_ABORTED',
  'HOLEPUNCH_PROBE_TIMEOUT',
  'PEER_BUSY'
])

const HOLEPUNCH_FAILED_CODES = new Set([
  'HOLEPUNCH_INVALID',
  'BAD_HOLEPUNCH_REPLY',
  'CANNOT_HOLEPUNCH',
  'REMOTE_NOT_HOLEPUNCHING',
  'REMOTE_NOT_HOLEPUNCHABLE',
  'RELAY_ABORTED'
])

const PEER_CONN_CODES = new Set([
  'PEER_CONNECTION_FAILED',
  'REMOTE_ABORTED',
  'HANDSHAKE_UNFINISHED',
  'HANDSHAKE_INVALID',
  'BAD_HANDSHAKE_REPLY',
  'STREAM_NOT_CONNECTED',
  'ECONNRESET',
  'ECONNREFUSED'
])

function isPunchRetryableCode (code) {
  return HOLEPUNCH_RETRYABLE_CODES.has(code)
}

// Upstream hyperdht@6.37.0 (`lib/connect.js:128, 175-179`) starts `connectAndHolepunch` without
// `.catch()` and awaits `connectThroughNode` on non-pooled `dht.socket` routes without try/catch.
// These two DHTError codes exclusively signal an in-flight RPC cancelled by local teardown or
// `dht.suspend()`, so entry points log them as non-fatal while keeping all other rejections fatal.
function isNonFatalDhtRejection (err) {
  return Boolean(
    err &&
    err.name === 'DHTError' &&
    (err.code === 'REQUEST_DESTROYED' || err.code === 'IO_SUSPENDED')
  )
}

function classifyDialError (err) {
  const code = (err && typeof err.code === 'string') ? err.code : ''
  const msg = sanitiseErrorMessage(err)
  if (code === 'PEER_NOT_FOUND' || code === 'NO_PEERS' || /\bPEER_NOT_FOUND\b/i.test(msg)) {
    return { code: 'PEER_NOT_FOUND', message: msg }
  }
  if (code === 'SUSPENDED' || code === 'IO_SUSPENDED') {
    return { code: 'SUSPENDED', message: msg }
  }
  if (code === 'HOLEPUNCH_DOUBLE_RANDOMIZED_NATS' || /\bHOLEPUNCH_DOUBLE_RANDOMIZED_NATS\b/i.test(msg)) {
    return { code: 'HOLEPUNCH_DOUBLE_RANDOMIZED_NATS', message: msg }
  }
  if (code === 'HOLEPUNCH_ABORTED' || /\bHOLEPUNCH_ABORTED\b/i.test(msg)) {
    return { code: 'HOLEPUNCH_ABORTED', message: msg }
  }
  if (code === 'HOLEPUNCH_PROBE_TIMEOUT' || /\bHOLEPUNCH_PROBE_TIMEOUT\b/i.test(msg)) {
    return { code: 'HOLEPUNCH_PROBE_TIMEOUT', message: msg }
  }
  // HyperDHT server.js (~line 627) aborts with ERROR.TRY_LATER (3) when the server-side
  // random-punch throttle trips without a relay token; connect.js surfaces that as
  // REMOTE_ABORTED('Remote aborted with error code 3'). Map both PEER_BUSY and code 3 to PEER_BUSY.
  if (code === 'PEER_BUSY' || (code === 'REMOTE_ABORTED' && /\berror code 3\b/i.test(msg))) {
    return { code: 'PEER_BUSY', message: msg }
  }
  if (
    HOLEPUNCH_FAILED_CODES.has(code) ||
    /\b(?:CANNOT_HOLEPUNCH|REMOTE_NOT_HOLEPUNCHABLE|REMOTE_NOT_HOLEPUNCHING|HOLEPUNCH_INVALID|BAD_HOLEPUNCH_REPLY|RELAY_ABORTED)\b/i.test(msg)
  ) {
    return { code: 'HOLEPUNCH_FAILED', message: msg }
  }
  if (code === 'SERVER_INCOMPATIBLE') {
    return { code: 'SERVER_INCOMPATIBLE', message: msg }
  }
  if (code === 'TIMEOUT' || code === 'ETIMEDOUT' || code === 'REQUEST_TIMEOUT') {
    return { code: 'TIMEOUT', message: msg }
  }
  if (PEER_CONN_CODES.has(code) || /PEER_CONNECTION_FAILED|HANDSHAKE|REMOTE_ABORTED/i.test(msg)) {
    return { code: 'PEER_CONNECTION_FAILED', message: msg }
  }
  if (code === 'NODE_DESTROYED' || code === 'EHOSTUNREACH' || code === 'ENETUNREACH') {
    return { code: 'DHT_UNAVAILABLE', message: msg }
  }
  return { code: 'PEER_CONNECTION_FAILED', message: msg }
}

module.exports = {
  IPC_PROTOCOL_VERSION,
  FRAME_HEADER_LEN,
  MAX_FRAME_PAYLOAD,
  INITIAL_STREAM_WINDOW,
  WINDOW_REFILL_THRESHOLD,
  GLOBAL_WORKLET_BUFFER_CAP,
  FrameType,
  DEFAULT_BOOTSTRAP,
  isHex64,
  validateBootstrapSpec,
  parseBootstrapNode,
  validateBootstrapList,
  writeU32BE,
  readU32BE,
  encodeFrame,
  encodeControl,
  encodeWindowUpdate,
  encodeEof,
  encodeReset,
  FrameDecoder,
  KEEPALIVE_HTTP_REQUEST,
  createKeepaliveResponseParser,
  extractDiagnosticErrorCode,
  firewallLabel,
  gatewayIdPrefix,
  sanitiseDiagCode,
  sanitiseDiagToken,
  sanitiseErrorMessage,
  isPunchRetryableCode,
  isNonFatalDhtRejection,
  classifyDialError
}
