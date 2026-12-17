// Self-contained end-to-end worklet tests against a local loopback HyperDHT testnet
// (NO public DHT, NO outbound UDP). Exercises:
// - Minimal in-test Appendix A invite responder (redeem -> admit device key -> reject replay)
// - Main server REST + WebSocket upgrade over HyperDHT through the worklet
// - Multi-identity isolation (no cross-identity connection pooling, N2)
// - Flow control (> 512 KiB stream with 256 KiB window & 64 KiB WINDOW_UPDATE refills, N3)
// - Typed error taxonomy (PEER_NOT_FOUND vs firewall PEER_CONNECTION_FAILED, N8/N9)
// - Suspend / resume and close_gateway lifecycle (N9)

import test from 'node:test'
import assert from 'node:assert/strict'
import crypto from 'node:crypto'
import http from 'node:http'
import net from 'node:net'
import dgram from 'node:dgram'
import { Duplex } from 'node:stream'
import DHT from 'hyperdht'
import createTestnet from 'hyperdht/testnet.js'
import b4a from 'b4a'

import {
  FrameDecoder,
  FrameType,
  INITIAL_STREAM_WINDOW,
  WINDOW_REFILL_THRESHOLD,
  encodeControl,
  encodeEof,
  encodeFrame,
  encodeReset,
  encodeWindowUpdate,
  readU32BE
} from '../src/protocol.cjs'
import { createWorkletHost } from '../src/worklet-core.cjs'

const INVITE_SALT = Buffer.from('hermes-p2p-invite-v1', 'ascii')

function makeDuplexPair () {
  let peerA, peerB
  peerA = new Duplex({
    read () {},
    write (chunk, _enc, cb) {
      peerB.push(chunk)
      cb()
    },
    final (cb) {
      peerB.push(null)
      cb()
    }
  })
  peerB = new Duplex({
    read () {},
    write (chunk, _enc, cb) {
      peerA.push(chunk)
      cb()
    },
    final (cb) {
      peerA.push(null)
      cb()
    }
  })
  return [peerA, peerB]
}

// Helper client driving the worklet's binary IPC framing (mirrors Rust P2pHub).
function createIpcHarness (hostIpc) {
  const dec = new FrameDecoder()
  const controlWaiters = []
  const streamHandlers = new Map()
  let nextReq = 1
  let nextStream = 1

  hostIpc.on('data', (chunk) => {
    for (const f of dec.push(chunk)) {
      if (f.type === FrameType.CONTROL) {
        const msg = JSON.parse(b4a.toString(f.payload, 'utf8'))
        const idx = controlWaiters.findIndex((w) => w.pred(msg))
        if (idx >= 0) {
          const [w] = controlWaiters.splice(idx, 1)
          clearTimeout(w.timer)
          w.resolve(msg)
        }
      } else {
        const h = streamHandlers.get(f.streamId)
        if (h) h(f)
      }
    }
  })

  function waitControl (pred, timeoutMs = 15000) {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        const idx = controlWaiters.indexOf(entry)
        if (idx >= 0) controlWaiters.splice(idx, 1)
        reject(new Error('timed out waiting for worklet control frame'))
      }, timeoutMs)
      const entry = { pred, resolve, reject, timer }
      controlWaiters.push(entry)
    })
  }

  function send (frame) {
    hostIpc.write(frame)
  }

  async function openStream ({ gatewayId, targetKey, deviceSeed, bootstrap, timeoutMs = 10000, keepalive = undefined }) {
    const reqId = nextReq++
    const streamId = nextStream++
    const buffered = []
    let onFrameCb = null
    streamHandlers.set(streamId, (f) => {
      if (onFrameCb) onFrameCb(f)
      else buffered.push(f)
    })

    const replyPromise = waitControl((m) => (m.op === 'opened' || m.op === 'open_error') && m.req_id === reqId, timeoutMs + 2000)
    const msg = {
      op: 'open',
      proto: 1,
      req_id: reqId,
      stream_id: streamId,
      gateway_id: gatewayId,
      target_key: targetKey,
      device_seed: deviceSeed,
      bootstrap,
      timeout_ms: timeoutMs
    }
    if (keepalive !== undefined) msg.keepalive = keepalive
    send(encodeControl(msg))
    const reply = await replyPromise
    if (reply.op === 'open_error') {
      streamHandlers.delete(streamId)
      const err = new Error(reply.message || reply.code)
      err.code = reply.code
      throw err
    }

    return {
      streamId,
      remoteKey: reply.remote_key,
      write (data) {
        const buf = b4a.isBuffer(data) ? data : b4a.from(data)
        send(encodeFrame(FrameType.DATA, streamId, buf))
      },
      eof () {
        send(encodeEof(streamId))
      },
      reset (reason = 'done') {
        send(encodeReset(streamId, reason))
        streamHandlers.delete(streamId)
      },
      windowUpdate (delta) {
        send(encodeWindowUpdate(streamId, delta))
      },
      onFrame (cb) {
        onFrameCb = cb
        while (buffered.length > 0) cb(buffered.shift())
      },
      readAll (autoWindow = true) {
        return new Promise((resolve, reject) => {
          const chunks = []
          let unacked = 0
          const handler = (f) => {
            if (f.type === FrameType.DATA) {
              chunks.push(f.payload)
              if (autoWindow) {
                unacked += f.payload.byteLength
                if (unacked >= WINDOW_REFILL_THRESHOLD) {
                  send(encodeWindowUpdate(streamId, unacked))
                  unacked = 0
                }
              }
            } else if (f.type === FrameType.EOF) {
              streamHandlers.delete(streamId)
              resolve(b4a.concat(chunks))
            } else if (f.type === FrameType.RESET) {
              streamHandlers.delete(streamId)
              reject(new Error(`stream reset: ${b4a.toString(f.payload, 'utf8')}`))
            }
          }
          onFrameCb = handler
          while (buffered.length > 0) handler(buffered.shift())
        })
      }
    }
  }

  return { waitControl, send, openStream }
}

async function createLocalTestnet () {
  // Real HyperDHT 3-node loopback testnet (127.0.0.1 only, zero outbound UDP).
  const tn = await createTestnet(3)
  const bootstrap = tn.bootstrap.map((b) => `${b.host}:${b.port}`)
  return {
    bootstrap,
    createNode: (opts = {}) => tn.createNode(opts),
    destroy: () => tn.destroy()
  }
}

test('worklet e2e: Appendix A invite redemption, REST + WS, multi-identity isolation, flow control, errors, lifecycle', async (t) => {
  const testnet = await createLocalTestnet()
  const cleanups = [() => testnet.destroy()]
  t.after(async () => {
    for (const fn of cleanups.reverse()) {
      await fn()
    }
  })

  // 1. Minimal fake local HTTP + WebSocket server (the "Hermes gateway").
  const gatewayServer = http.createServer((req, res) => {
    if (req.url === '/api/ping') {
      const body = JSON.stringify({ ok: true, method: req.method, path: req.url })
      res.writeHead(200, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(body) })
      res.end(body)
      return
    }
    if (req.url === '/api/big') {
      // 600 KiB payload (> 256 KiB initial window) to verify credit-based flow control!
      const payload = Buffer.alloc(600 * 1024, 0x61)
      res.writeHead(200, { 'content-type': 'application/octet-stream', 'content-length': payload.length })
      res.end(payload)
      return
    }
    res.writeHead(404)
    res.end('not found')
  })
  gatewayServer.on('upgrade', (req, socket) => {
    const key = req.headers['sec-websocket-key']
    const accept = crypto.createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64')
    const proto = req.headers['sec-websocket-protocol'] || ''
    const resp =
      'HTTP/1.1 101 Switching Protocols\r\n' +
      'Upgrade: websocket\r\n' +
      'Connection: Upgrade\r\n' +
      `Sec-WebSocket-Accept: ${accept}\r\n` +
      (proto ? `Sec-WebSocket-Protocol: ${proto.split(',')[0].trim()}\r\n` : '') +
      '\r\n'
    socket.write(resp)
    socket.on('data', (chunk) => socket.write(chunk)) // echo raw bytes back
  })
  const openGatewaySockets = new Set()
  gatewayServer.on('connection', (sock) => {
    openGatewaySockets.add(sock)
    sock.on('close', () => openGatewaySockets.delete(sock))
  })
  await new Promise((resolve) => gatewayServer.listen(0, '127.0.0.1', resolve))
  const gatewayPort = gatewayServer.address().port
  cleanups.push(() => new Promise((resolve) => {
    for (const sock of openGatewaySockets) sock.destroy()
    gatewayServer.closeAllConnections?.()
    gatewayServer.close(resolve)
  }))

  // 2. Minimal in-test P2P server + Appendix A invite responder on the local testnet.
  const serverDht = testnet.createNode()
  await serverDht.ready()

  const serverKp = DHT.keyPair(crypto.randomBytes(32))
  const serverPubHex = b4a.toString(serverKp.publicKey, 'hex')
  const allowedDevices = new Set()
  const seenRemoteKeys = []

  const mainServer = serverDht.createServer({
    firewall (remotePublicKey) {
      const hex = b4a.toString(remotePublicKey, 'hex')
      return !allowedDevices.has(hex)
    }
  }, (stream) => {
    seenRemoteKeys.push(b4a.toString(stream.remotePublicKey, 'hex'))
    const local = net.connect({ host: '127.0.0.1', port: gatewayPort })
    stream.pipe(local)
    local.pipe(stream)
    stream.on('error', () => local.destroy())
    stream.on('close', () => local.destroy())
    local.on('error', () => stream.destroy())
    local.on('close', (hadError) => { if (hadError) stream.destroy() })
  })
  await mainServer.listen(serverKp)
  cleanups.push(() => mainServer.close())

  // Appendix A invite responder (single-use atomic redeem)
  const inviteT = crypto.randomBytes(32)
  const listenerSeed = Buffer.from(crypto.hkdfSync('sha256', inviteT, INVITE_SALT, Buffer.from('keypair', 'ascii'), 32))
  const listenerKp = DHT.keyPair(listenerSeed)
  const listenerPubHex = b4a.toString(listenerKp.publicKey, 'hex')
  const authBuf = Buffer.from(crypto.hkdfSync('sha256', inviteT, INVITE_SALT, Buffer.from('auth', 'ascii'), 32))
  const authShaHex = crypto.createHash('sha256').update(authBuf).digest('hex')
  const authB64u = authBuf.toString('base64url')
  let redeemed = false

  const inviteServer = serverDht.createServer((stream) => {
    const chunks = []
    let len = 0
    stream.on('data', (chunk) => {
      chunks.push(chunk)
      len += chunk.byteLength
      if (len > 1024) {
        stream.end(JSON.stringify({ ok: false, error: 'bad_request' }) + '\n')
        return
      }
      const joined = b4a.concat(chunks)
      const nl = joined.indexOf(0x0a)
      if (nl === -1) return
      const line = b4a.toString(joined.subarray(0, nl), 'utf8')
      let req
      try { req = JSON.parse(line) } catch {
        stream.end(JSON.stringify({ ok: false, error: 'bad_request' }) + '\n')
        return
      }
      if (req.v !== 1 || req.s !== serverPubHex || typeof req.auth !== 'string') {
        stream.end(JSON.stringify({ ok: false, error: 'invalid' }) + '\n')
        return
      }
      const gotSha = crypto.createHash('sha256').update(Buffer.from(req.auth, 'base64url')).digest('hex')
      if (!crypto.timingSafeEqual(Buffer.from(gotSha, 'hex'), Buffer.from(authShaHex, 'hex'))) {
        stream.end(JSON.stringify({ ok: false, error: 'invalid' }) + '\n')
        return
      }
      if (redeemed) {
        stream.end(JSON.stringify({ ok: false, error: 'used' }) + '\n')
        return
      }
      redeemed = true
      const deviceHex = b4a.toString(stream.remotePublicKey, 'hex')
      allowedDevices.add(deviceHex)
      stream.end(JSON.stringify({ ok: true, label: 'TestPhone' }) + '\n')
    })
  })
  await inviteServer.listen(listenerKp)
  cleanups.push(() => inviteServer.close())

  // 3. Start our real worklet host over an in-memory IPC pair.
  const [hostIpc, workletIpc] = makeDuplexPair()
  const harness = createIpcHarness(hostIpc)
  const readyPromise = harness.waitControl((m) => m.op === 'ready')
  const host = createWorkletHost({
    ipc: workletIpc,
    DHT,
    createDhtOptions: (opts) => ({ ...opts, ephemeral: true, host: '127.0.0.1' })
  })
  cleanups.push(() => host.shutdown())
  const ready = await readyPromise
  assert.equal(ready.proto, 1)

  // 4. Redeem invite through the worklet with Device A's seed.
  const deviceASeed = crypto.randomBytes(32).toString('hex')
  const deviceAPub = b4a.toString(DHT.keyPair(b4a.from(deviceASeed, 'hex')).publicKey, 'hex')

  // First try wrong auth -> server returns invalid and does NOT burn the invite!
  {
    const s = await harness.openStream({
      gatewayId: 'invite:bad',
      targetKey: listenerPubHex,
      deviceSeed: deviceASeed,
      bootstrap: testnet.bootstrap
    })
    s.write(JSON.stringify({ v: 1, s: serverPubHex, auth: Buffer.alloc(32, 0).toString('base64url') }) + '\n')
    s.eof()
    const reply = JSON.parse(b4a.toString(await s.readAll(), 'utf8').trim())
    assert.deepEqual(reply, { ok: false, error: 'invalid' })
    assert.equal(redeemed, false)
  }

  // Now redeem with real auth -> succeeds!
  {
    const s = await harness.openStream({
      gatewayId: 'invite:good',
      targetKey: listenerPubHex,
      deviceSeed: deviceASeed,
      bootstrap: testnet.bootstrap
    })
    s.write(JSON.stringify({ v: 1, s: serverPubHex, auth: authB64u }) + '\n')
    s.eof()
    const reply = JSON.parse(b4a.toString(await s.readAll(), 'utf8').trim())
    assert.deepEqual(reply, { ok: true, label: 'TestPhone' })
    assert.ok(allowedDevices.has(deviceAPub))
  }

  // Replay fails with "used"
  {
    const s = await harness.openStream({
      gatewayId: 'invite:replay',
      targetKey: listenerPubHex,
      deviceSeed: deviceASeed,
      bootstrap: testnet.bootstrap
    })
    s.write(JSON.stringify({ v: 1, s: serverPubHex, auth: authB64u }) + '\n')
    s.eof()
    const reply = JSON.parse(b4a.toString(await s.readAll(), 'utf8').trim())
    assert.deepEqual(reply, { ok: false, error: 'used' })
  }

  // 5. Device A connects to main server: REST + WS + 600 KiB flow-controlled response!
  {
    const s = await harness.openStream({
      gatewayId: 'gw-a',
      targetKey: serverPubHex,
      deviceSeed: deviceASeed,
      bootstrap: testnet.bootstrap
    })
    s.write('GET /api/ping HTTP/1.1\r\nHost: hermes-p2p.invalid\r\nConnection: close\r\n\r\n')
    s.eof()
    const raw = b4a.toString(await s.readAll(), 'utf8')
    assert.ok(raw.startsWith('HTTP/1.1 200 OK\r\n'))
    assert.ok(raw.includes('{"ok":true,"method":"GET","path":"/api/ping"}'))
  }

  // WebSocket upgrade check (hermes-gateway-v1)
  {
    const s = await harness.openStream({
      gatewayId: 'gw-a',
      targetKey: serverPubHex,
      deviceSeed: deviceASeed,
      bootstrap: testnet.bootstrap
    })
    const wsKey = crypto.randomBytes(16).toString('base64')
    s.write(
      'GET /api/ws HTTP/1.1\r\n' +
      'Host: hermes-p2p.invalid\r\n' +
      'Upgrade: websocket\r\n' +
      'Connection: Upgrade\r\n' +
      `Sec-WebSocket-Key: ${wsKey}\r\n` +
      'Sec-WebSocket-Version: 13\r\n' +
      'Sec-WebSocket-Protocol: hermes-gateway-v1\r\n\r\n'
    )
    const got101 = await new Promise((resolve, reject) => {
      let acc = b4a.alloc(0)
      s.onFrame((f) => {
        if (f.type === FrameType.DATA) {
          acc = b4a.concat([acc, f.payload])
          const str = b4a.toString(acc, 'utf8')
          if (str.includes('\r\n\r\n')) resolve(str)
        } else if (f.type === FrameType.RESET) {
          reject(new Error('unexpected reset'))
        }
      })
    })
    assert.ok(got101.startsWith('HTTP/1.1 101 Switching Protocols'))
    assert.ok(got101.includes('Sec-WebSocket-Protocol: hermes-gateway-v1'))
    s.reset('done')
  }

  // Flow control: 600 KiB download (> 256 KiB initial window) pauses until WINDOW_UPDATEs arrive!
  {
    const s = await harness.openStream({
      gatewayId: 'gw-a',
      targetKey: serverPubHex,
      deviceSeed: deviceASeed,
      bootstrap: testnet.bootstrap
    })
    s.write('GET /api/big HTTP/1.1\r\nHost: hermes-p2p.invalid\r\nConnection: close\r\n\r\n')
    s.eof()

    let receivedWithoutCredit = 0
    let done = false
    let resolveWindowFilled
    const windowFilled = new Promise((resolve) => {
      resolveWindowFilled = resolve
    })
    const chunks = []
    const finished = new Promise((resolve, reject) => {
      s.onFrame((f) => {
        if (f.type === FrameType.DATA) {
          chunks.push(f.payload)
          receivedWithoutCredit += f.payload.byteLength
          if (receivedWithoutCredit >= INITIAL_STREAM_WINDOW) {
            resolveWindowFilled()
          }
        } else if (f.type === FrameType.EOF) {
          done = true
          resolveWindowFilled()
          resolve(b4a.concat(chunks))
        } else if (f.type === FrameType.RESET) {
          reject(new Error(`unexpected reset: ${b4a.toString(f.payload, 'utf8')}`))
        }
      })
    })
    // Prevent an unhandled rejection if an earlier assertion throws before `await finished`.
    finished.catch(() => {})

    // Explicitly wait until the initial 256 KiB window fills, then settle briefly to confirm UDX pauses.
    let windowTimer
    try {
      await Promise.race([
        windowFilled,
        finished,
        new Promise((_, reject) => {
          windowTimer = setTimeout(
            () => reject(new Error(`timed out waiting for initial ${INITIAL_STREAM_WINDOW} byte window (got ${receivedWithoutCredit})`)),
            5000
          )
        })
      ])
    } finally {
      clearTimeout(windowTimer)
    }
    await new Promise((r) => setTimeout(r, 100))
    assert.equal(receivedWithoutCredit, INITIAL_STREAM_WINDOW, 'must pause cleanly at 256 KiB window')
    assert.equal(done, false)

    // Refill credit in 64 KiB increments until complete.
    for (let i = 0; i < 64 && !done; i++) {
      s.windowUpdate(WINDOW_REFILL_THRESHOLD)
      await Promise.race([finished, new Promise((r) => setTimeout(r, 30))])
    }
    const all = await finished
    assert.ok(all.byteLength > 600 * 1024)
  }

  // 6. Multi-identity isolation (N2): Device B (unpaired) connects to SAME serverKey through SAME worklet -> rejected!
  const deviceBSeed = crypto.randomBytes(32).toString('hex')
  const deviceBPub = b4a.toString(DHT.keyPair(b4a.from(deviceBSeed, 'hex')).publicKey, 'hex')
  await assert.rejects(
    () => harness.openStream({
      gatewayId: 'gw-b',
      targetKey: serverPubHex,
      deviceSeed: deviceBSeed,
      bootstrap: testnet.bootstrap,
      timeoutMs: 5000
    }),
    (err) => err.code === 'PEER_CONNECTION_FAILED' || err.code === 'TIMEOUT'
  )

  // Now admit Device B -> connects with Device B's distinct remotePublicKey!
  allowedDevices.add(deviceBPub)
  {
    const s = await harness.openStream({
      gatewayId: 'gw-b',
      targetKey: serverPubHex,
      deviceSeed: deviceBSeed,
      bootstrap: testnet.bootstrap
    })
    s.write('GET /api/ping HTTP/1.1\r\nHost: hermes-p2p.invalid\r\nConnection: close\r\n\r\n')
    s.eof()
    const raw = b4a.toString(await s.readAll(), 'utf8')
    assert.ok(raw.startsWith('HTTP/1.1 200 OK'))
    assert.equal(seenRemoteKeys[seenRemoteKeys.length - 1], deviceBPub)
  }

  // 7. Unknown peer key -> PEER_NOT_FOUND
  await assert.rejects(
    () => harness.openStream({
      gatewayId: 'gw-unknown',
      targetKey: crypto.randomBytes(32).toString('hex'),
      deviceSeed: deviceASeed,
      bootstrap: testnet.bootstrap,
      timeoutMs: 5000
    }),
    (err) => err.code === 'PEER_NOT_FOUND'
  )

  // 8. Suspend / resume + DHT pooling check (one DHT per distinct bootstrap list)
  assert.equal(host.stats().dhtCount, 1)
  const suspPromise = harness.waitControl((m) => m.op === 'suspended')
  harness.send(encodeControl({ op: 'suspend', proto: 1 }))
  await suspPromise
  assert.equal(host.stats().suspended, true)

  const resmPromise = harness.waitControl((m) => m.op === 'resumed')
  harness.send(encodeControl({ op: 'resume', proto: 1 }))
  await resmPromise
  assert.equal(host.stats().suspended, false)
})

test('worklet e2e: reusableSocket route reuse preserves N2 identity isolation and queues multi-gateway dials', async (t) => {
  const testnet = await createLocalTestnet()
  const cleanups = [() => testnet.destroy()]
  t.after(async () => {
    for (const fn of cleanups.reverse()) {
      await fn()
    }
  })

  const serverDht = testnet.createNode()
  await serverDht.ready()

  // Server A opts into `reusableSocket: true` (matching updated hermes-p2p server).
  const serverAKp = DHT.keyPair(crypto.randomBytes(32))
  const serverAPubHex = b4a.toString(serverAKp.publicKey, 'hex')
  const allowedA = new Set()
  const seenRemoteKeysA = []

  const serverA = serverDht.createServer({
    reusableSocket: true,
    firewall (remotePublicKey) {
      return !allowedA.has(b4a.toString(remotePublicKey, 'hex'))
    }
  }, (stream) => {
    seenRemoteKeysA.push(b4a.toString(stream.remotePublicKey, 'hex'))
    stream.on('data', (chunk) => stream.write(chunk))
    stream.on('end', () => stream.end())
    stream.on('error', () => {})
  })
  await serverA.listen(serverAKp)
  cleanups.push(() => serverA.close())

  // Server B does NOT enable `reusableSocket` (proves backwards compatibility with old servers).
  const serverBKp = DHT.keyPair(crypto.randomBytes(32))
  const serverBPubHex = b4a.toString(serverBKp.publicKey, 'hex')
  const serverB = serverDht.createServer((stream) => {
    stream.on('data', (chunk) => stream.write(chunk))
    stream.on('end', () => stream.end())
    stream.on('error', () => {})
  })
  await serverB.listen(serverBKp)
  cleanups.push(() => serverB.close())

  let capturedDht = null
  class ObservingDHT extends DHT {
    constructor (opts) {
      super(opts)
      capturedDht = this
    }
  }

  const [hostIpc, workletIpc] = makeDuplexPair()
  const harness = createIpcHarness(hostIpc)
  const readyPromise = harness.waitControl((m) => m.op === 'ready')
  const host = createWorkletHost({
    ipc: workletIpc,
    DHT: ObservingDHT,
    createDhtOptions: (opts) => ({ ...opts, ephemeral: true, host: '127.0.0.1' })
  })
  cleanups.push(() => host.shutdown())
  await readyPromise

  const deviceASeed = crypto.randomBytes(32).toString('hex')
  const deviceAPub = b4a.toString(DHT.keyPair(b4a.from(deviceASeed, 'hex')).publicKey, 'hex')
  const deviceBSeed = crypto.randomBytes(32).toString('hex')
  const deviceBPub = b4a.toString(DHT.keyPair(b4a.from(deviceBSeed, 'hex')).publicKey, 'hex')
  allowedA.add(deviceAPub)

  // 1. Device A opens stream 1 to Server A -> populates reusable UDX route on the client DHT.
  const s1 = await harness.openStream({
    gatewayId: 'gw-a',
    targetKey: serverAPubHex,
    deviceSeed: deviceASeed,
    bootstrap: testnet.bootstrap
  })
  s1.write('ping-1')
  s1.eof()
  assert.equal(b4a.toString(await s1.readAll(), 'utf8'), 'ping-1')
  assert.ok(capturedDht, 'worklet must construct DHT instance')
  // Pin ALL HyperDHT 6.37.0 fields inspected/hooked by worklet-core.cjs so future upgrades fail loudly here.
  assert.equal(capturedDht._socketPool?.routes?._routes instanceof Map, true, '_socketPool.routes._routes must be a Map')
  assert.equal(typeof capturedDht._socketPool?.routes?.add, 'function', '_socketPool.routes.add must exist')
  assert.equal(typeof capturedDht._socketPool?.routes?.get, 'function', '_socketPool.routes.get must exist')
  assert.equal(typeof capturedDht._socketPool?.lookup, 'function', '_socketPool.lookup must exist')
  assert.equal(typeof capturedDht._socketPool?.setReusable, 'function', '_socketPool.setReusable must exist')
  assert.equal(typeof capturedDht._router?.peerHandshake, 'function', '_router.peerHandshake must exist')
  assert.equal(typeof capturedDht.request, 'function', 'dht.request must exist')
  assert.equal(typeof capturedDht.session, 'function', 'dht.session must exist')
  assert.equal(typeof capturedDht.fullyBootstrapped, 'function', 'dht.fullyBootstrapped must exist')
  assert.equal(typeof capturedDht.bootstrapped, 'boolean', 'dht.bootstrapped must exist')
  assert.equal(typeof DHT.hash, 'function', 'DHT.hash must exist')
  assert.ok(capturedDht.socket, 'dht.socket must exist')
  assert.equal(typeof capturedDht._randomPunchInterval, 'number', '_randomPunchInterval must exist')
  assert.equal(typeof capturedDht._randomPunches, 'number', '_randomPunches must exist')
  assert.equal(typeof capturedDht._randomPunchLimit, 'number', '_randomPunchLimit must exist')
  assert.equal(typeof capturedDht._lastRandomPunch, 'number', '_lastRandomPunch must exist')

  const routeAfterFirst = capturedDht._socketPool.routes.get(serverAKp.publicKey)
  assert.ok(routeAfterFirst, 'reusableSocket: true server+client must cache UDX route')
  assert.equal(typeof routeAfterFirst.gc, 'function', 'cached route.gc must exist')
  assert.equal(typeof routeAfterFirst.address?.port, 'number', 'cached route.address must exist')
  assert.ok(routeAfterFirst.socket, 'cached route.socket must exist')

  // 2. Concurrent opens to Server A (reusing cached route) and legacy Server B (queued) both succeed!
  const [s2, sLegacy] = await Promise.all([
    harness.openStream({
      gatewayId: 'gw-a',
      targetKey: serverAPubHex,
      deviceSeed: deviceASeed,
      bootstrap: testnet.bootstrap
    }),
    harness.openStream({
      gatewayId: 'gw-b',
      targetKey: serverBPubHex,
      deviceSeed: deviceASeed,
      bootstrap: testnet.bootstrap
    })
  ])
  s2.write('ping-2')
  s2.eof()
  sLegacy.write('legacy-ok')
  sLegacy.eof()
  assert.equal(b4a.toString(await s2.readAll(), 'utf8'), 'ping-2')
  assert.equal(b4a.toString(await sLegacy.readAll(), 'utf8'), 'legacy-ok')

  // 3. N2 identity isolation over a reused route: while s3 keeps Server A's route warm as Device A,
  //    unpaired Device B dialing Server A through the SAME DHT is rejected by Server A's firewall.
  const sKeepWarm = await harness.openStream({
    gatewayId: 'gw-a',
    targetKey: serverAPubHex,
    deviceSeed: deviceASeed,
    bootstrap: testnet.bootstrap
  })
  assert.ok(capturedDht._socketPool.routes.get(serverAKp.publicKey), 'route must remain cached while sKeepWarm is open')

  await assert.rejects(
    () => harness.openStream({
      gatewayId: 'gw-a-unpaired',
      targetKey: serverAPubHex,
      deviceSeed: deviceBSeed,
      bootstrap: testnet.bootstrap,
      timeoutMs: 5000
    }),
    (err) => err.code === 'PEER_CONNECTION_FAILED' || err.code === 'TIMEOUT'
  )

  // Once Device B is admitted, Device B connects over the reused route with Device B's own Noise identity!
  allowedA.add(deviceBPub)
  const sDeviceB = await harness.openStream({
    gatewayId: 'gw-a-device-b',
    targetKey: serverAPubHex,
    deviceSeed: deviceBSeed,
    bootstrap: testnet.bootstrap
  })
  sDeviceB.write('from-device-b')
  sDeviceB.eof()
  assert.equal(b4a.toString(await sDeviceB.readAll(), 'utf8'), 'from-device-b')
  assert.equal(seenRemoteKeysA[seenRemoteKeysA.length - 1], deviceBPub, 'server must authenticate Device B key, not Device A')

  sKeepWarm.reset('done')
})

test('worklet e2e: cached dht.socket route avoids hyperdht retryRoute unhandled rejections (RESET, suspend, close_gateway, stale route)', async (t) => {
  const unhandledRejections = []
  const onUnhandled = (err) => { unhandledRejections.push(err) }
  process.on('unhandledRejection', onUnhandled)

  const testnet = await createLocalTestnet()
  const cleanups = [
    () => { process.removeListener('unhandledRejection', onUnhandled) },
    () => testnet.destroy()
  ]
  t.after(async () => {
    for (const fn of cleanups.reverse()) {
      await fn()
    }
  })

  const serverKp = DHT.keyPair()
  const serverPubHex = b4a.toString(serverKp.publicKey, 'hex')
  const deviceSeed = crypto.randomBytes(32).toString('hex')

  const serverNode1 = testnet.createNode({ ephemeral: false, firewalled: false, host: '127.0.0.1' })
  cleanups.push(() => serverNode1.destroy())
  await serverNode1.ready()

  const server1 = serverNode1.createServer({ reusableSocket: true })
  server1.on('connection', (socket) => {
    socket.on('data', (d) => socket.write(d))
    socket.on('end', () => socket.end())
    socket.on('error', () => {})
  })
  await server1.listen(serverKp)
  cleanups.push(() => server1.close().catch(() => {}))

  let capturedDht = null
  class InspectableDHT extends DHT {
    constructor (opts) {
      super(opts)
      capturedDht = this
    }
  }

  const [hostIpc, workletIpc] = makeDuplexPair()
  const host = createWorkletHost({
    ipc: workletIpc,
    DHT: InspectableDHT,
    createDhtOptions: (o) => ({ ...o, ephemeral: true, firewalled: false, host: '127.0.0.1' })
  })
  cleanups.push(() => host.shutdown())
  const harness = createIpcHarness(hostIpc)
  await harness.waitControl((m) => m.op === 'ready')

  // Warm stream populates a non-pooled `dht.socket` entry in `_socketPool.routes`.
  const sWarm = await harness.openStream({
    gatewayId: 'gw-warm',
    targetKey: serverPubHex,
    deviceSeed,
    bootstrap: testnet.bootstrap
  })
  assert.ok(capturedDht, 'worklet must construct DHT')
  const cachedRoute = capturedDht._socketPool.routes.get(serverKp.publicKey)
  assert.ok(cachedRoute, 'warm stream must cache route')
  assert.equal(cachedRoute.socket, capturedDht.socket, 'route must land on dht.socket to cover hyperdht retryRoute bug')
  assert.equal(capturedDht._socketPool.lookup(cachedRoute.socket), null, 'dht.socket must not be in _socketPool')

  // Helper to send raw open frames and observe settlement without throwing on cancellation.
  let rawReq = 1000
  let rawStream = 1000
  function sendRawOpen (gatewayId, timeoutMs = 5000) {
    const reqId = rawReq++
    const streamId = rawStream++
    const settled = new Promise((resolve) => {
      harness.waitControl((m) => (m.op === 'opened' || m.op === 'open_error') && m.req_id === reqId, timeoutMs + 1000)
        .then(resolve)
        .catch(() => resolve({ op: 'cancelled_no_reply', req_id: reqId, stream_id: streamId }))
    })
    harness.send(encodeControl({
      op: 'open',
      proto: 1,
      req_id: reqId,
      stream_id: streamId,
      gateway_id: gatewayId,
      target_key: serverPubHex,
      device_seed: deviceSeed,
      bootstrap: testnet.bootstrap,
      timeout_ms: timeoutMs
    }))
    return { reqId, streamId, settled }
  }

  // (a) 10x open + immediate RESET (CancelGuard teardown mid-handshake).
  for (let i = 0; i < 10; i++) {
    const req = sendRawOpen('gw-reset')
    await new Promise((r) => setImmediate(r))
    harness.send(encodeReset(req.streamId, 'cancel'))
  }
  await new Promise((r) => setTimeout(r, 80))

  // (b) open + suspend -> must settle cleanly with SUSPENDED (never crash with IO_SUSPENDED / REQUEST_DESTROYED).
  const susOpen = sendRawOpen('gw-suspend')
  const susAck = harness.waitControl((m) => m.op === 'suspended' && m.req_id === 9001)
  harness.send(encodeControl({ op: 'suspend', proto: 1, req_id: 9001 }))
  const susReply = await susOpen.settled
  await susAck
  assert.equal(susReply.op, 'open_error')
  assert.equal(susReply.code, 'SUSPENDED')

  const resAck = harness.waitControl((m) => m.op === 'resumed' && m.req_id === 9002)
  harness.send(encodeControl({ op: 'resume', proto: 1, req_id: 9002 }))
  await resAck
  sWarm.reset('done')

  // Re-warm the cached `dht.socket` route after suspend/resume (suspend closes old sockets).
  const sWarm2 = await harness.openStream({
    gatewayId: 'gw-warm-2',
    targetKey: serverPubHex,
    deviceSeed,
    bootstrap: testnet.bootstrap
  })
  const cachedRoute2 = capturedDht._socketPool.routes.get(serverKp.publicKey)
  assert.ok(cachedRoute2 && cachedRoute2.socket === capturedDht.socket && !capturedDht._socketPool.lookup(cachedRoute2.socket))

  // (c) open + close_gateway -> destroys in-flight dial cleanly without unhandled rejection.
  const closeOpen = sendRawOpen('gw-close-me')
  await new Promise((r) => setImmediate(r))
  harness.send(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: 'gw-close-me' }))
  await new Promise((r) => setTimeout(r, 80))
  void closeOpen

  // (d) Stale route: cleanly close sWarm2 (EOF, not error) and tear down server1 so the stale
  //     `dht.socket` route remains cached in `_socketPool.routes`, then re-listen the SAME key
  //     on a brand-new node -> must bypass stale retryRoute and connect cleanly via DHT!
  sWarm2.eof()
  await sWarm2.readAll()
  await server1.close()
  await serverNode1.destroy()
  const staleRoute = capturedDht._socketPool.routes.get(serverKp.publicKey)
  assert.ok(staleRoute && staleRoute.socket === capturedDht.socket, 'stale dht.socket route must remain in routes map')

  const serverNode2 = testnet.createNode({ ephemeral: false, firewalled: false, host: '127.0.0.1' })
  cleanups.push(() => serverNode2.destroy())
  await serverNode2.ready()
  const server2 = serverNode2.createServer({ reusableSocket: true })
  server2.on('connection', (socket) => {
    socket.on('data', (d) => socket.write(b4a.concat([b4a.from('v2:'), d])))
    socket.on('end', () => socket.end())
    socket.on('error', () => {})
  })
  await server2.listen(serverKp)
  cleanups.push(() => server2.close().catch(() => {}))

  const sRecovered = await harness.openStream({
    gatewayId: 'gw-stale-recovered',
    targetKey: serverPubHex,
    deviceSeed,
    bootstrap: testnet.bootstrap,
    timeoutMs: 8000
  })
  sRecovered.write('hello')
  sRecovered.eof()
  assert.equal(b4a.toString(await sRecovered.readAll(), 'utf8'), 'v2:hello')

  // Also test stale route with server completely offline -> settles promptly with a code, 0 unhandled rejections.
  await server2.close()
  await serverNode2.destroy()
  await assert.rejects(
    () => harness.openStream({
      gatewayId: 'gw-stale-offline',
      targetKey: serverPubHex,
      deviceSeed,
      bootstrap: testnet.bootstrap,
      timeoutMs: 4000
    }),
    (err) => typeof err.code === 'string' && err.code.length > 0
  )

  await new Promise((r) => setTimeout(r, 150))
  assert.deepEqual(
    unhandledRejections.map((e) => `${e?.name}:${e?.code}:${e?.message}`),
    [],
    'no unhandledRejection may escape across RESET, suspend, close_gateway, or stale route'
  )
})

test('worklet e2e (firewalled): keepalive anchor preserves pooled SocketRef past 3.5s LINGER_TIME while unanchored route expires, and 403 marks unsupported', async (t) => {
  const cleanups = []
  const unhandledRejections = []
  const onRejection = (err) => unhandledRejections.push(err)
  process.on('unhandledRejection', onRejection)
  t.after(async () => {
    process.removeListener('unhandledRejection', onRejection)
    for (const fn of cleanups.reverse()) { try { await fn() } catch {} }
  })

  const testnet = await createTestnet(5)
  cleanups.push(() => testnet.destroy())
  const bootstrapSpecs = testnet.bootstrap.map((b) => `${b.host}:${b.port}`)

  const makeHttpP2pServer = async ({ supportKeepalive, keepaliveDelayMs = 0 }) => {
    const keepaliveTimers = new Set()
    const keepaliveHits = []
    let rawErrors = 0
    let serverPooledSocket = null
    const httpServer = http.createServer((req, res) => {
      if (req.method === 'GET' && req.url === '/_hermes-p2p/v1/keepalive') {
        keepaliveHits.push(Date.now())
        if (!supportKeepalive) {
          res.writeHead(403, { 'Content-Type': 'text/plain', Connection: 'close' })
          res.end('Forbidden\n')
          return
        }
        const startStreaming = () => {
          if (res.destroyed || res.writableEnded) return
          res.writeHead(200, { 'Content-Type': 'text/plain', 'Cache-Control': 'no-store', Connection: 'close' })
          res.write('ok\n')
          const timer = setInterval(() => {
            if (!res.destroyed && !res.writableEnded) { try { res.write('ok\n') } catch {} }
          }, 100)
          keepaliveTimers.add(timer)
          res.on('close', () => { clearInterval(timer); keepaliveTimers.delete(timer) })
        }
        if (keepaliveDelayMs > 0) {
          const delayTimer = setTimeout(() => { keepaliveTimers.delete(delayTimer); startStreaming() }, keepaliveDelayMs)
          keepaliveTimers.add(delayTimer)
          res.on('close', () => { clearTimeout(delayTimer); keepaliveTimers.delete(delayTimer) })
        } else {
          startStreaming()
        }
        return
      }
      const body = JSON.stringify({ ok: true })
      res.writeHead(200, { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(body), Connection: 'close' })
      res.end(body)
    })
    await new Promise((resolve) => httpServer.listen(0, '127.0.0.1', resolve))
    const port = httpServer.address().port
    cleanups.push(() => {
      for (const timer of keepaliveTimers) { clearInterval(timer); clearTimeout(timer) }
      return new Promise((resolve) => httpServer.close(() => resolve()))
    })

    // quickFirewall: false keeps loopback nodes genuinely firewalled so every connect uses pooled SocketRef holepunching.
    const node = testnet.createNode({ ephemeral: true, firewalled: true, quickFirewall: false, host: '127.0.0.1' })
    cleanups.push(() => node.destroy())
    await node.ready()
    const kp = DHT.keyPair()
    const server = node.createServer({ reusableSocket: true })
    server.on('connection', (dhtSock) => {
      if (dhtSock.rawStream) {
        if (!serverPooledSocket && dhtSock.rawStream.socket && node._socketPool.lookup(dhtSock.rawStream.socket)) {
          serverPooledSocket = dhtSock.rawStream.socket
        }
        dhtSock.rawStream.on('error', () => { rawErrors += 1 })
      }
      const local = net.connect(port, '127.0.0.1')
      dhtSock.pipe(local).pipe(dhtSock)
      dhtSock.on('error', () => { try { local.destroy() } catch {} })
      local.on('error', () => { try { dhtSock.destroy() } catch {} })
    })
    await server.listen(kp)
    cleanups.push(() => server.close().catch(() => {}))
    return {
      node,
      pubKey: kp.publicKey,
      pubHex: b4a.toString(kp.publicKey, 'hex'),
      keepaliveHits,
      get rawErrors () { return rawErrors },
      get pooledRef () { return serverPooledSocket ? node._socketPool.lookup(serverPooledSocket) : null }
    }
  }

  // Delay the keepalive 200 response by 150 ms so an 8-open burst lands while the anchor is still dialing.
  const newSrv = await makeHttpP2pServer({ supportKeepalive: true, keepaliveDelayMs: 150 })
  const oldSrv = await makeHttpP2pServer({ supportKeepalive: false })

  let capturedDht = null
  let holepunchCallbacks = 0
  class InspectableDHT extends DHT {
    constructor (opts) { super(opts); capturedDht = this }
    connect (target, opts) {
      const origHp = opts && opts.holepunch
      const wrapped = origHp ? (...args) => { holepunchCallbacks += 1; return origHp(...args) } : undefined
      return super.connect(target, { ...opts, localConnection: false, ...(wrapped ? { holepunch: wrapped } : {}) })
    }
  }

  let clockOffsetMs = 0
  const [hostIpc, workletIpc] = makeDuplexPair()
  const harness = createIpcHarness(hostIpc)
  const readyPromise = harness.waitControl((m) => m.op === 'ready')
  const host = createWorkletHost({
    ipc: workletIpc,
    DHT: InspectableDHT,
    now: () => Date.now() + clockOffsetMs,
    createDhtOptions: (base) => ({ ...base, ephemeral: true, firewalled: true, quickFirewall: false, host: '127.0.0.1' })
  })
  cleanups.push(() => host.shutdown())
  await readyPromise

  const deviceSeed = crypto.randomBytes(32).toString('hex')
  const getDiag = async (gatewayId) => {
    const reqId = 70000 + Math.floor(Math.random() * 10000)
    const p = harness.waitControl((m) => m.op === 'diagnostics' && m.req_id === reqId, 4000)
    harness.send(encodeControl({ op: 'get_diagnostics', proto: 1, req_id: reqId, gateway_id: gatewayId }))
    return p
  }
  const doPing = async (gatewayId, targetKey, keepalive) => {
    const s = await harness.openStream({ gatewayId, targetKey, deviceSeed, bootstrap: bootstrapSpecs, keepalive, timeoutMs: 12000 })
    s.write('GET /api/ping HTTP/1.1\r\nHost: hermes-p2p.invalid\r\nConnection: close\r\n\r\n')
    s.eof()
    assert.ok(b4a.toString(await s.readAll(), 'utf8').includes('{"ok":true}'))
  }

  // 1. Anchored firewalled server: first stream punches pooled SocketRef, anchor launches via microtask,
  //    and 7 more concurrent/staggered opens while anchor is still dialing MUST keep the single anchor
  //    alive (1 keepalive hit total, 0 server rawStream RSTs, server pooled SocketRef stays reusable).
  await doPing('00263722-anchored', newSrv.pubHex, true)
  const burst = []
  for (let i = 0; i < 7; i++) {
    burst.push(doPing('00263722-anchored', newSrv.pubHex, true))
    await new Promise((r) => setTimeout(r, 15))
  }
  await Promise.all(burst)
  const deadline = Date.now() + 6000
  let diagNew = null
  while (Date.now() < deadline) {
    diagNew = await getDiag('00263722-anchored')
    if (diagNew.keepalive_state === 'open') break
    await new Promise((r) => setTimeout(r, 40))
  }
  assert.equal(diagNew.keepalive_state, 'open')
  assert.equal(newSrv.keepaliveHits.length, 1, '8-open burst while anchor dials must trigger exactly 1 keepalive hit')
  assert.equal(newSrv.rawErrors, 0, '8-open burst must cause zero server-side rawStream RST errors')
  assert.ok(newSrv.pooledRef && newSrv.pooledRef.reusable === true, 'server pooled SocketRef must stay reusable')
  assert.ok(diagNew.events.some((e) => e.event === 'keepalive_open' && e.reused_route === true), 'anchor must ride first stream pooled route')

  const routeAnchoredBefore = capturedDht._socketPool.routes.get(newSrv.pubKey)
  const pooledRefBefore = routeAnchoredBefore && capturedDht._socketPool.lookup(routeAnchoredBefore.socket)
  assert.ok(routeAnchoredBefore && pooledRefBefore, 'anchored route must be a pooled SocketRef')
  assert.equal(typeof pooledRefBefore.active, 'function', 'SocketRef.active must exist')
  assert.equal(typeof pooledRefBefore.inactive, 'function', 'SocketRef.inactive must exist')
  assert.equal(typeof pooledRefBefore.free, 'boolean', 'SocketRef.free must exist')
  assert.equal(typeof pooledRefBefore._closed, 'boolean', 'SocketRef._closed must exist')
  assert.equal(typeof pooledRefBefore.socket?.idle, 'boolean', 'SocketRef.socket.idle must exist')

  // 2. Inverse (no anchor): first stream punches a pooled SocketRef with keepalive=false.
  await doPing('11223344-unanchored', oldSrv.pubHex, false)
  const routeUnanchoredBefore = capturedDht._socketPool.routes.get(oldSrv.pubKey)
  assert.ok(routeUnanchoredBefore && capturedDht._socketPool.lookup(routeUnanchoredBefore.socket), 'unanchored route must start on a pooled SocketRef')

  // Wait > 3.5 s completely idle (0 foreground streams) past HyperDHT's 3 s LINGER_TIME.
  await new Promise((r) => setTimeout(r, 100))
  assert.equal(host.stats().streamCount, 0, 'all foreground streams must be closed before idle wait')
  await new Promise((r) => setTimeout(r, 3600))

  const routeAnchoredAfter = capturedDht._socketPool.routes.get(newSrv.pubKey)
  assert.ok(routeAnchoredAfter && routeAnchoredAfter.socket === routeAnchoredBefore.socket, 'anchored pooled SocketRef must survive >3.5 s idle')
  assert.equal(capturedDht._socketPool.routes.get(oldSrv.pubKey), null, 'unanchored pooled SocketRef must expire after 3 s LINGER_TIME')

  // 3. Post-idle foreground stream to anchored server must reuse the route with ZERO holepunch callbacks!
  holepunchCallbacks = 0
  await doPing('00263722-anchored', newSrv.pubHex, true)
  assert.equal(holepunchCallbacks, 0, 'post-idle stream on anchored route must not invoke holepunch')
  const diagAfter = await getDiag('00263722-anchored')
  assert.ok(diagAfter.events.some((e) => e.event === 'dial_ok' && e.reused_route === true), 'post-idle dial_ok must report reused_route === true')

  // 4. Old server (403) with keepalive=true marks unsupported once and keeps REST working cleanly.
  await doPing('22334455-old', oldSrv.pubHex, true)
  const oldDeadline = Date.now() + 6000
  let diagOld = null
  while (Date.now() < oldDeadline) {
    diagOld = await getDiag('22334455-old')
    if (diagOld.keepalive_state === 'unsupported') break
    await new Promise((r) => setTimeout(r, 40))
  }
  assert.equal(diagOld.keepalive_state, 'unsupported')
  assert.equal(oldSrv.keepaliveHits.length, 1)
  assert.ok(diagOld.events.some((e) => e.event === 'keepalive_unsupported' && e.error_code === 'HTTP_403'))
  await doPing('22334455-old', oldSrv.pubHex, true)
  await new Promise((r) => setTimeout(r, 80))
  assert.equal(oldSrv.keepaliveHits.length, 1, 'old 403 server must not be retried')

  // 5. Suspend/resume/close_gateway/shutdown settle cleanly with 0 unhandled rejections.
  const susAck = harness.waitControl((m) => m.op === 'suspended' && m.req_id === 8001)
  harness.send(encodeControl({ op: 'suspend', proto: 1, req_id: 8001 }))
  await susAck
  const resAck = harness.waitControl((m) => m.op === 'resumed' && m.req_id === 8002)
  harness.send(encodeControl({ op: 'resume', proto: 1, req_id: 8002 }))
  await resAck
  harness.send(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: '00263722-anchored' }))
  await host.shutdown()

  assert.deepEqual(
    unhandledRejections.map((e) => `${e?.name}:${e?.code}:${e?.message}`),
    [],
    'no unhandledRejection during firewalled keepalive testnet lifecycle'
  )
})

test('worklet e2e (firewalled real HyperDHT): staggered stale probes cap at ~1s with ONE recovery punch and 0 REPLACED, and rc.3 server parallel dials never serialize', { timeout: 35000 }, async (t) => {
  const cleanups = []
  const unhandledRejections = []
  const onRejection = (err) => unhandledRejections.push(err)
  process.on('unhandledRejection', onRejection)
  t.after(async () => {
    process.removeListener('unhandledRejection', onRejection)
    for (const fn of cleanups.reverse()) { try { await fn() } catch {} }
  })

  const testnet = await createTestnet(5)
  cleanups.push(() => testnet.destroy())
  const bootstrapSpecs = testnet.bootstrap.map((b) => `${b.host}:${b.port}`)

  // Silent UDP blackhole port so poisoned route reuse probes genuinely time out via dht-rpc.
  const blackhole = dgram.createSocket('udp4')
  await new Promise((resolve) => blackhole.bind(0, '127.0.0.1', resolve))
  const blackholePort = blackhole.address().port
  cleanups.push(() => new Promise((resolve) => blackhole.close(resolve)))

  // Server 1: modern reusableSocket:true + keepalive endpoint (pausable heartbeats to simulate real NAT death).
  const keepaliveTimers = new Set()
  let pauseHeartbeats = false
  let keepaliveReturn404 = false
  const httpServer = http.createServer((req, res) => {
    if (req.method === 'GET' && req.url === '/_hermes-p2p/v1/keepalive') {
      if (keepaliveReturn404) {
        res.writeHead(404, { 'Content-Length': 0, Connection: 'close' })
        res.end()
        return
      }
      res.writeHead(200, { 'Content-Type': 'text/plain', 'Cache-Control': 'no-store', Connection: 'close' })
      res.write('ok\n')
      const timer = setInterval(() => {
        if (!pauseHeartbeats && !res.destroyed && !res.writableEnded) { try { res.write('ok\n') } catch {} }
      }, 200)
      keepaliveTimers.add(timer)
      res.on('close', () => { clearInterval(timer); keepaliveTimers.delete(timer) })
      return
    }
    const body = '{"ok":true}'
    res.writeHead(200, { 'Content-Type': 'application/json', 'Content-Length': body.length, Connection: 'close' })
    res.end(body)
  })
  await new Promise((resolve) => httpServer.listen(0, '127.0.0.1', resolve))
  const httpPort = httpServer.address().port
  cleanups.push(() => {
    for (const tm of keepaliveTimers) clearInterval(tm)
    return new Promise((resolve) => httpServer.close(resolve))
  })

  const srvNode = testnet.createNode({ ephemeral: true, firewalled: true, quickFirewall: false, host: '127.0.0.1' })
  cleanups.push(() => srvNode.destroy())
  await srvNode.ready()
  const srvKp = DHT.keyPair()
  const srvPubHex = b4a.toString(srvKp.publicKey, 'hex')
  const srv = srvNode.createServer({ reusableSocket: true })
  srv.on('connection', (dhtSock) => {
    const local = net.connect(httpPort, '127.0.0.1')
    dhtSock.pipe(local).pipe(dhtSock)
    dhtSock.on('error', () => { try { local.destroy() } catch {} })
    local.on('error', () => { try { dhtSock.destroy() } catch {} })
  })
  await srv.listen(srvKp)
  cleanups.push(() => srv.close().catch(() => {}))

  // Server 2: rc.3-style server (reusableSocket: false) that holds 3 concurrent dials open together
  // before replying, proving N parallel dials are NOT serialized!
  const rc3Node = testnet.createNode({ ephemeral: true, firewalled: true, quickFirewall: false, host: '127.0.0.1' })
  cleanups.push(() => rc3Node.destroy())
  await rc3Node.ready()
  const rc3Kp = DHT.keyPair()
  const rc3PubHex = b4a.toString(rc3Kp.publicKey, 'hex')
  const rc3Sockets = []
  let rc3BarrierResolved = false
  let resolveRc3Barrier = null
  const rc3Barrier = new Promise((r) => { resolveRc3Barrier = r })
  const rc3Srv = rc3Node.createServer({ reusableSocket: false })
  rc3Srv.on('connection', (sock) => {
    rc3Sockets.push(sock)
    if (rc3Sockets.length >= 3 && !rc3BarrierResolved) {
      rc3BarrierResolved = true
      resolveRc3Barrier()
    }
    rc3Barrier.then(() => {
      if (!sock.destroyed) {
        sock.write('rc3-parallel-ok')
        sock.end()
      }
    })
    sock.on('error', () => {})
  })
  await rc3Srv.listen(rc3Kp)
  cleanups.push(() => rc3Srv.close().catch(() => {}))

  let capturedDht = null
  let holepunchCalls = 0
  class InspectableDHT extends DHT {
    constructor (opts) { super(opts); capturedDht = this }
    connect (target, opts) {
      const origHp = opts && opts.holepunch
      const wrapped = origHp ? (...args) => { holepunchCalls += 1; return origHp(...args) } : undefined
      // `fastOpen: false` mirrors a real NAT firewall that drops unsolicited packets, forcing full holepunch.
      return super.connect(target, { ...opts, localConnection: false, fastOpen: false, ...(wrapped ? { holepunch: wrapped } : {}) })
    }
  }

  let clockOffsetMs = 0
  const [hostIpc, workletIpc] = makeDuplexPair()
  const harness = createIpcHarness(hostIpc)
  const readyPromise = harness.waitControl((m) => m.op === 'ready')
  const host = createWorkletHost({
    ipc: workletIpc,
    DHT: InspectableDHT,
    now: () => Date.now() + clockOffsetMs,
    createDhtOptions: (base) => ({ ...base, ephemeral: true, firewalled: true, quickFirewall: false, host: '127.0.0.1' })
  })
  cleanups.push(() => host.shutdown())
  await readyPromise

  const deviceSeed = crypto.randomBytes(32).toString('hex')
  const doPing = async (gatewayId, targetKey, keepalive = true) => {
    const s = await harness.openStream({ gatewayId, targetKey, deviceSeed, bootstrap: bootstrapSpecs, keepalive, timeoutMs: 12000 })
    s.write('GET /api/ping HTTP/1.1\r\nHost: hermes-p2p.invalid\r\nConnection: close\r\n\r\n')
    s.eof()
    assert.ok(b4a.toString(await s.readAll(), 'utf8').includes('{"ok":true}'))
  }
  const getFullDiag = async () => {
    const reqId = 71000 + Math.floor(Math.random() * 10000)
    const p = harness.waitControl((m) => m.op === 'diagnostics' && m.req_id === reqId, 4000)
    harness.send(encodeControl({ op: 'get_diagnostics', proto: 1, req_id: reqId, all: true, after_seq: 0 }))
    return p
  }

  // 1. Warm route + keepalive anchor on real firewalled HyperDHT.
  await doPing('f7cabb28-stagger', srvPubHex, true)
  const waitAnchor = Date.now() + 5000
  while (Date.now() < waitAnchor) {
    const d = await getFullDiag()
    if (d.gateways.some((g) => g.gateway_prefix === 'f7cabb28' && g.keepalive_state === 'open')) break
    await new Promise((r) => setTimeout(r, 40))
  }
  const routeBefore = capturedDht._socketPool.routes.get(srvKp.publicKey)
  assert.ok(routeBefore, 'route must be cached before poisoning')
  const oldSock = routeBefore.socket
  // Wait for at least 2 heartbeats so observedIntervalMs (~200 ms) is learned.
  await new Promise((r) => setTimeout(r, 260))

  // 1b. agy #2 (real HyperDHT): plain active `resume` (no reason, grace-window foreground) MUST keep route & anchor!
  holepunchCalls = 0
  const plainResumeAck = harness.waitControl((m) => m.op === 'resumed' && m.req_id === 9101, 4000)
  harness.send(encodeControl({ op: 'resume', proto: 1, req_id: 9101 }))
  await plainResumeAck
  await doPing('f7cabb28-stagger', srvPubHex, true)
  assert.equal(holepunchCalls, 0, 'plain active resume on healthy route must NOT re-punch (agy #2 / claude M1)')
  assert.equal(capturedDht._socketPool.routes.get(srvKp.publicKey)?.socket, oldSock, 'plain active resume must keep cached socket')

  // 2. Poison cached route address & pause heartbeats past observedInterval+jitter (~300ms) to simulate real NAT death;
  //    launch STAGGERED requests R1 (t=0) and R2 (t=250ms).
  pauseHeartbeats = true
  await new Promise((r) => setTimeout(r, 320))
  routeBefore.address = { host: '127.0.0.1', port: blackholePort }
  holepunchCalls = 0
  const tStart = Date.now()
  const pR1 = doPing('f7cabb28-stagger', srvPubHex, true)
  await new Promise((r) => setTimeout(r, 250))
  const pR2 = doPing('f7cabb28-stagger', srvPubHex, true)
  await Promise.all([pR1, pR2])
  pauseHeartbeats = false
  const recoveryMs = Date.now() - tStart

  assert.ok(recoveryMs < 2800, `bounded ~1s reuse probe + recovery must finish well under 4s (took ${recoveryMs}ms)`)
  assert.equal(holepunchCalls, 1, `staggered stale probes must perform exactly ONE recovery punch (got ${holepunchCalls})`)
  const routeAfter = capturedDht._socketPool.routes.get(srvKp.publicKey)
  assert.ok(routeAfter && routeAfter.socket !== oldSock, 'fresh recovery route must overwrite stale route')

  // 3. Follow-up request immediately reuses the newly published route with 0 punches!
  holepunchCalls = 0
  await doPing('f7cabb28-stagger', srvPubHex, true)
  assert.equal(holepunchCalls, 0, 'request after recovery must reuse new route with 0 holepunches')

  await new Promise((r) => setTimeout(r, 100))
  const diag = await getFullDiag()
  const reuseFail = diag.events.find((e) => e.event === 'route_reuse_fail')
  assert.ok(reuseFail && reuseFail.duration_ms < 2000, `bounded reuse probe must time out in ~1s (got ${reuseFail?.duration_ms}ms)`)
  assert.equal(
    diag.events.filter((e) => e.event === 'keepalive_close' && e.error_code === 'REPLACED').length,
    0,
    'staggered stale-route recovery must produce ZERO anchor REPLACED churn'
  )

  // 4. codex #1 (real HyperDHT freeze): simulate OS freeze (> watchdog + 5 s) -> two concurrent dials
  //    MUST preserve freeze grace & perform at most ONE recovery punch if dead (never 2 punches)!
  const waitAnchor2 = Date.now() + 4000
  while (Date.now() < waitAnchor2) {
    const d = await getFullDiag()
    if (d.gateways.some((g) => g.gateway_prefix === 'f7cabb28' && g.keepalive_state === 'open')) break
    await new Promise((r) => setTimeout(r, 40))
  }
  const routePreFreeze = capturedDht._socketPool.routes.get(srvKp.publicKey)
  assert.ok(routePreFreeze, 'route must be cached before freeze check')
  pauseHeartbeats = true
  clockOffsetMs += 45000 // > 35 s watchdog + 5 s overdue -> enters freeze grace!
  routePreFreeze.address = { host: '127.0.0.1', port: blackholePort }
  holepunchCalls = 0
  await Promise.all([
    doPing('f7cabb28-stagger', srvPubHex, true),
    doPing('f7cabb28-stagger', srvPubHex, true)
  ])
  pauseHeartbeats = false
  assert.equal(holepunchCalls, 1, `simulated freeze + 2 concurrent requests must perform ONE recovery punch (got ${holepunchCalls})`)

  // 5. agy #3 (real HyperDHT suspend/resume): suspend MUST evict all routes & close pooled sockets with 0 lingering,
  //    and post-suspend resume MUST start clean with 0 route_reuse_fail!
  const waitAnchor3 = Date.now() + 4000
  while (Date.now() < waitAnchor3) {
    const d = await getFullDiag()
    if (d.gateways.some((g) => g.gateway_prefix === 'f7cabb28' && g.keepalive_state === 'open')) break
    await new Promise((r) => setTimeout(r, 40))
  }
  assert.ok(capturedDht._socketPool.routes._routes.size >= 1)
  const diagBeforeSuspend = await getFullDiag()
  const reuseFailsBeforeSuspend = diagBeforeSuspend.events.filter((e) => e.event === 'route_reuse_fail').length
  const suspAck = harness.waitControl((m) => m.op === 'suspended' && m.req_id === 9102, 4000)
  harness.send(encodeControl({ op: 'suspend', proto: 1, req_id: 9102 }))
  await suspAck
  // Allow async UDX socket.close() event loop tick to remove closed sockets from _sockets.
  const waitPoolEmpty = Date.now() + 1000
  while (Date.now() < waitPoolEmpty && capturedDht._socketPool._sockets.size > 0) {
    await new Promise((r) => setTimeout(r, 20))
  }
  assert.equal(capturedDht._socketPool.routes._routes.size, 0, 'suspend must evict all cached routes (agy #3)')
  assert.equal(capturedDht._socketPool._lingering.size, 0, 'suspend must leave 0 lingering pooled sockets (agy #3)')
  assert.equal(capturedDht._socketPool._sockets.size, 0, 'suspend must close all pooled sockets cleanly (agy #3)')
  const postSuspResumeAck = harness.waitControl((m) => m.op === 'resumed' && m.req_id === 9103, 4000)
  harness.send(encodeControl({ op: 'resume', proto: 1, req_id: 9103 }))
  await postSuspResumeAck
  // claude MINOR-1 (real HyperDHT): 2 concurrent dials right after suspend/resume must single-flight ONE punch & 0 REPLACED!
  holepunchCalls = 0
  await Promise.all([
    doPing('f7cabb28-stagger', srvPubHex, true),
    doPing('f7cabb28-stagger', srvPubHex, true)
  ])
  assert.equal(holepunchCalls, 1, `post-suspend concurrent dials must perform ONE recovery punch (got ${holepunchCalls}) (claude MINOR-1)`)
  await new Promise((r) => setTimeout(r, 120))
  const diagAfterSuspend = await getFullDiag()
  const reuseFailsAfterSuspend = diagAfterSuspend.events.filter((e) => e.event === 'route_reuse_fail').length
  assert.equal(reuseFailsAfterSuspend, reuseFailsBeforeSuspend, 'post-suspend wake must start clean with 0 route_reuse_fail')
  assert.equal(
    diagAfterSuspend.events.filter((e) => e.event === 'keepalive_close' && e.error_code === 'REPLACED').length,
    0,
    'post-suspend concurrent dials must produce ZERO anchor REPLACED churn (claude MINOR-1)'
  )
  // codex #3 (real HyperDHT): every route_publish from a host dial carries sid correlating with dial_ok.
  const pubsAfter = diagAfterSuspend.events.filter((e) => e.event === 'route_publish')
  assert.ok(pubsAfter.length >= 2 && pubsAfter.every((e) => typeof e.sid === 'number' && e.sid > 0), `real HyperDHT route_publish must carry sid (codex #3): ${JSON.stringify(pubsAfter)}`)

  // 5b. claude MINOR-2 (real HyperDHT + dht-rpc inflight contract pin): rc.4 server without keepalive
  //     endpoint gets 1 retry (~2 s) instead of single-packet retry:false (~1 s) or full 3 retries (~4 s).
  assert.equal(Array.isArray(capturedDht.io?.inflight), true, 'dht-rpc io.inflight contract pin must hold')
  keepaliveReturn404 = true
  harness.send(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: 'f7cabb28-stagger', reason: 'reconnect' }))
  await doPing('f7cabb28-stagger', srvPubHex, true)
  const waitUnsup = Date.now() + 4000
  while (Date.now() < waitUnsup) {
    const d = await getFullDiag()
    if (d.gateways.some((g) => g.gateway_prefix === 'f7cabb28' && g.keepalive_state === 'unsupported')) break
    await new Promise((r) => setTimeout(r, 40))
  }
  await new Promise((r) => setTimeout(r, 30))
  if (!capturedDht._socketPool.routes.get(srvKp.publicKey)) {
    await doPing('f7cabb28-stagger', srvPubHex, true)
  }
  const routeRc4NoKa = capturedDht._socketPool.routes.get(srvKp.publicKey)
  assert.ok(routeRc4NoKa, 'rc.4 no-keepalive route must be cached')
  routeRc4NoKa.address = { host: '127.0.0.1', port: blackholePort }
  const failsBeforeRc4 = (await getFullDiag()).events.filter((e) => e.event === 'route_reuse_fail').length
  await doPing('f7cabb28-stagger', srvPubHex, true)
  const rc4Fails = (await getFullDiag()).events.filter((e) => e.event === 'route_reuse_fail')
  assert.ok(rc4Fails.length > failsBeforeRc4)
  const lastRc4Fail = rc4Fails[rc4Fails.length - 1]
  assert.ok(
    lastRc4Fail.duration_ms >= 1500 && lastRc4Fail.duration_ms < 3200,
    `rc.4 keepalive-unsupported reuse probe must allow 1 retry (~2 s, got ${lastRc4Fail.duration_ms} ms) (claude MINOR-2)`
  )
  keepaliveReturn404 = false

  // 6. rc.3 server (no reusableSocket): 3 parallel dials MUST all connect concurrently without waiting on each other!
  const rc3Dials = [0, 1, 2].map(() =>
    harness.openStream({ gatewayId: '685e575a-rc3', targetKey: rc3PubHex, deviceSeed, bootstrap: bootstrapSpecs, keepalive: false, timeoutMs: 8000 })
      .then(async (s) => b4a.toString(await s.readAll(), 'utf8'))
  )
  const rc3Bodies = await Promise.all(rc3Dials)
  assert.deepEqual(rc3Bodies, ['rc3-parallel-ok', 'rc3-parallel-ok', 'rc3-parallel-ok'])
  assert.equal(rc3Sockets.length, 3, 'all 3 parallel dials to rc.3 server must connect concurrently (unserialized)')
  assert.equal(capturedDht._socketPool.routes.get(rc3Kp.publicKey), null, 'rc.3 server never publishes a cached route')

  await host.shutdown()
  assert.deepEqual(
    unhandledRejections.map((e) => `${e?.name}:${e?.code}:${e?.message}`),
    [],
    'no unhandledRejection during real-HyperDHT staggered stale recovery or rc.3 parallel dials'
  )
})

test('worklet e2e (firewalled real HyperDHT cold start): awaits bootstrap before first dial and coalesces N concurrent cold opens into 1 punch', { timeout: 25000 }, async (t) => {
  const cleanups = []
  const unhandledRejections = []
  const onRejection = (err) => unhandledRejections.push(err)
  process.on('unhandledRejection', onRejection)
  t.after(async () => {
    process.removeListener('unhandledRejection', onRejection)
    for (const fn of cleanups.reverse()) { try { await fn() } catch {} }
  })

  const testnet = await createTestnet(5)
  cleanups.push(() => testnet.destroy())
  const bootstrapSpecs = testnet.bootstrap.map((b) => `${b.host}:${b.port}`)

  const srvNode = testnet.createNode({ ephemeral: true, firewalled: true, quickFirewall: false, host: '127.0.0.1' })
  cleanups.push(() => srvNode.destroy())
  await srvNode.ready()
  const srvKp = DHT.keyPair()
  const srvPubHex = b4a.toString(srvKp.publicKey, 'hex')
  const srv = srvNode.createServer({ reusableSocket: true })
  srv.on('connection', (sock) => {
    sock.on('data', (chunk) => sock.write(chunk))
    sock.on('end', () => sock.end())
    sock.on('error', () => {})
  })
  await srv.listen(srvKp)
  cleanups.push(() => srv.close().catch(() => {}))

  let capturedDht = null
  let firstConnectBootstrapped = null
  let holepunchCalls = 0
  let connectCalls = 0
  class ColdInspectDHT extends DHT {
    constructor (opts) { super(opts); capturedDht = this }
    connect (target, opts) {
      connectCalls += 1
      if (firstConnectBootstrapped === null) firstConnectBootstrapped = this.bootstrapped
      const origHp = opts && opts.holepunch
      const wrapped = origHp ? (...args) => { holepunchCalls += 1; return origHp(...args) } : undefined
      return super.connect(target, { ...opts, localConnection: false, fastOpen: false, ...(wrapped ? { holepunch: wrapped } : {}) })
    }
  }

  const [hostIpc, workletIpc] = makeDuplexPair()
  const harness = createIpcHarness(hostIpc)
  const readyPromise = harness.waitControl((m) => m.op === 'ready')
  const host = createWorkletHost({
    ipc: workletIpc,
    DHT: ColdInspectDHT,
    createDhtOptions: (base) => ({ ...base, ephemeral: true, firewalled: true, quickFirewall: false, host: '127.0.0.1' })
  })
  cleanups.push(() => host.shutdown())
  await readyPromise

  const deviceSeed = crypto.randomBytes(32).toString('hex')
  const openEcho = async (label) => {
    const s = await harness.openStream({
      gatewayId: '17dad515-cold',
      targetKey: srvPubHex,
      deviceSeed,
      bootstrap: bootstrapSpecs,
      keepalive: false,
      timeoutMs: 12000
    })
    s.write(label)
    s.eof()
    assert.equal(b4a.toString(await s.readAll(), 'utf8'), label)
  }

  // Fire 3 concurrent cold opens immediately on a brand-new worklet (no DHT, no route yet).
  await Promise.all([openEcho('cold-ws'), openEcho('cold-rest-1'), openEcho('cold-rest-2')])

  assert.equal(typeof capturedDht.fullyBootstrapped, 'function', 'HyperDHT must expose fullyBootstrapped()')
  assert.equal(firstConnectBootstrapped, true, 'first dht.connect() must run strictly after DHT bootstrap completes')
  assert.equal(holepunchCalls, 1, `3 concurrent cold opens must produce exactly 1 holepunch (got ${holepunchCalls})`)
  assert.equal(connectCalls, 3, 'all 3 streams must connect (1 fresh punch + 2 route reuses)')
  assert.ok(capturedDht._socketPool.routes.get(srvKp.publicKey), 'route must be cached after cold establishment')

  // Later dial does not wait for bootstrap and omits boot_wait_ms.
  await openEcho('warm-rest-3')
  assert.equal(holepunchCalls, 1, 'warm follow-up dial must reuse route with 0 additional punches')

  const reqId = 79001
  const diagP = harness.waitControl((m) => m.op === 'diagnostics' && m.req_id === reqId, 4000)
  harness.send(encodeControl({ op: 'get_diagnostics', proto: 1, req_id: reqId, all: true, after_seq: 0 }))
  const diag = await diagP
  const dialOks = diag.events.filter((e) => e.event === 'dial_ok')
  assert.ok(dialOks.length >= 2)
  assert.equal(typeof dialOks[0].boot_wait_ms, 'number', `first dial_ok must carry boot_wait_ms: ${JSON.stringify(dialOks[0])}`)
  assert.equal(dialOks[dialOks.length - 1].boot_wait_ms, undefined, `later dial_ok must omit boot_wait_ms: ${JSON.stringify(dialOks[dialOks.length - 1])}`)
  assert.equal(diag.events.filter((e) => e.event === 'single_flight_join').length, 2)

  await host.shutdown()
  assert.deepEqual(
    unhandledRejections.map((e) => `${e?.name}:${e?.code}:${e?.message}`),
    [],
    'no unhandledRejection during real-HyperDHT cold start'
  )
})
