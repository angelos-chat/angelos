// Focused unit tests for worklet-core invariants (Items C, D, J, R):
// - fatal framing error emits `fatal`, shuts down, closes IPC, and invokes `onFatal`
// - serialized overlapping suspend/resume converges to the latest desired state
// - 8 MiB global buffer cap enforced across BOTH host->peer (TX) and peer->host (RX) directions
// - close_gateway isolates gateways cleanly
// - open while suspended fails with DHT_UNAVAILABLE
// - MAX_CONCURRENT_STREAMS (128) fails 129th stream with BUFFER_LIMIT
// - IPC write backpressure pauses UDX and flushes on drain
// - multi-bootstrap dhtPool separation

import test from 'node:test'
import assert from 'node:assert/strict'
import Module from 'node:module'
import { EventEmitter } from 'node:events'
import { Duplex } from 'node:stream'
import { Duplex as StreamxDuplex } from 'streamx'
import b4a from 'b4a'

import {
  FrameDecoder,
  FrameType,
  GLOBAL_WORKLET_BUFFER_CAP,
  MAX_FRAME_PAYLOAD,
  encodeControl,
  encodeEof,
  encodeFrame,
  encodeReset,
  encodeWindowUpdate
} from '../src/protocol.cjs'
import { createWorkletHost, resolveDefaultMonoNow } from '../src/worklet-core.cjs'

function makeFakeUdx ({ writeReturns = true } = {}) {
  const ee = new EventEmitter()
  ee.paused = false
  ee.destroyed = false
  ee.ended = false
  ee.writes = []
  ee.remotePublicKey = b4a.alloc(32, 0xaa)
  ee.write = (chunk) => {
    ee.writes.push(b4a.from(chunk))
    return typeof writeReturns === 'function' ? writeReturns(chunk) : writeReturns
  }
  ee.end = () => { ee.ended = true }
  ee.pause = () => { ee.paused = true }
  ee.resume = () => { ee.paused = false }
  ee.destroy = () => { ee.destroyed = true }
  return ee
}

function makeFakeDhtClass ({
  onConnect = null,
  onSuspend = null,
  onResume = null
} = {}) {
  const instances = []
  class FakeDHT {
    constructor (opts) {
      this.opts = opts
      this.suspended = false
      this.destroyed = false
      this.lifecycleEvents = []
      this.connects = []
      instances.push(this)
    }

    static keyPair (seed) {
      return { publicKey: b4a.from(seed), secretKey: b4a.alloc(64) }
    }

    async ready () {}

    connect (target, opts) {
      const udx = onConnect ? onConnect(this, target, opts) : makeFakeUdx()
      this.connects.push({ target, opts, udx })
      queueMicrotask(() => {
        if (!udx.destroyed) udx.emit('open')
      })
      return udx
    }

    async suspend () {
      this.lifecycleEvents.push('suspend:start')
      if (onSuspend) await onSuspend(this)
      this.suspended = true
      this.lifecycleEvents.push('suspend:end')
    }

    async resume () {
      this.lifecycleEvents.push('resume:start')
      if (onResume) await onResume(this)
      this.suspended = false
      this.lifecycleEvents.push('resume:end')
    }

    async destroy () {
      this.destroyed = true
    }
  }
  FakeDHT.instances = instances
  return FakeDHT
}

function makeHarness (FakeDHT, { ipcWriteOk = () => true, onFatal = null, hostOptions = {} } = {}) {
  const toHost = []
  const decoder = new FrameDecoder()
  const controls = []
  const dataFrames = []
  const eofs = []
  const resets = []
  const windowUpdates = []
  const waiters = []

  const workletIpc = new EventEmitter()
  workletIpc.ended = false
  workletIpc.destroyed = false
  workletIpc.write = (buf) => {
    toHost.push(b4a.from(buf))
    for (const f of decoder.push(buf)) {
      if (f.type === FrameType.CONTROL) {
        const msg = JSON.parse(b4a.toString(f.payload, 'utf8'))
        controls.push(msg)
        for (let i = waiters.length - 1; i >= 0; i--) {
          if (waiters[i].pred(msg)) {
            const [w] = waiters.splice(i, 1)
            w.resolve(msg)
          }
        }
      } else if (f.type === FrameType.DATA) {
        dataFrames.push(f)
      } else if (f.type === FrameType.EOF) {
        eofs.push(f.streamId)
      } else if (f.type === FrameType.RESET) {
        resets.push({ streamId: f.streamId, reason: b4a.toString(f.payload, 'utf8') })
      } else if (f.type === FrameType.WINDOW_UPDATE) {
        windowUpdates.push(f)
      }
    }
    return ipcWriteOk()
  }
  workletIpc.end = () => { workletIpc.ended = true }
  workletIpc.destroy = () => { workletIpc.destroyed = true }

  const host = createWorkletHost({ ipc: workletIpc, DHT: FakeDHT, onFatal, ...hostOptions })

  const sendToWorklet = (buf) => workletIpc.emit('data', buf)
  const waitControl = (pred, timeoutMs = 2000) => {
    const existing = controls.find(pred)
    if (existing) return Promise.resolve(existing)
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('timeout waiting for control')), timeoutMs)
      waiters.push({
        pred,
        resolve: (m) => { clearTimeout(timer); resolve(m) }
      })
    })
  }

  let nextReq = 1
  const openStream = async (
    streamId,
    {
      gatewayId = 'gw-1',
      bootstrap = undefined,
      targetKey = 'a'.repeat(64),
      deviceSeed = 'b'.repeat(64),
      timeoutMs = 5000,
      keepalive = undefined,
      focused = undefined
    } = {}
  ) => {
    const reqId = nextReq++
    const p = new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`open timeout req ${reqId}`)), Math.max(2000, timeoutMs + 1000))
      waiters.push({
        pred: (m) => (m.op === 'opened' || m.op === 'open_error') && m.req_id === reqId,
        resolve: (m) => { clearTimeout(timer); resolve(m) }
      })
    })
    const msg = {
      op: 'open',
      proto: 1,
      req_id: reqId,
      stream_id: streamId,
      gateway_id: gatewayId,
      target_key: targetKey,
      device_seed: deviceSeed,
      timeout_ms: timeoutMs
    }
    if (bootstrap !== undefined) msg.bootstrap = bootstrap
    if (keepalive !== undefined) msg.keepalive = keepalive
    if (focused !== undefined) msg.focused = focused
    sendToWorklet(encodeControl(msg))
    return p
  }

  const getDiagnostics = async (gatewayId = undefined, extra = null) => {
    const reqId = nextReq++
    const p = new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`diagnostics timeout req ${reqId}`)), 2000)
      waiters.push({
        pred: (m) => m.op === 'diagnostics' && m.req_id === reqId,
        resolve: (m) => { clearTimeout(timer); resolve(m) }
      })
    })
    const msg = { op: 'get_diagnostics', proto: 1, req_id: reqId }
    if (gatewayId !== undefined) msg.gateway_id = gatewayId
    if (extra) Object.assign(msg, extra)
    sendToWorklet(encodeControl(msg))
    return p
  }

  const getFullDiagnostics = async () => {
    const events = []
    let afterSeq = 0
    let firstPage = null
    let pages = 0
    for (let i = 0; i < 32; i++) {
      const page = await getDiagnostics(undefined, { all: true, after_seq: afterSeq })
      pages += 1
      if (!firstPage) firstPage = page
      events.push(...page.events)
      if (!page.has_more) break
      afterSeq = page.last_seq
    }
    return { ...firstPage, events, pages }
  }

  return {
    host,
    workletIpc,
    controls,
    dataFrames,
    eofs,
    resets,
    windowUpdates,
    sendToWorklet,
    waitControl,
    openStream,
    getDiagnostics,
    getFullDiagnostics
  }
}

test('Item C: framing error sends fatal, closes IPC, destroys DHT, and invokes onFatal', async () => {
  const FakeDHT = makeFakeDhtClass()
  let fatalErr = null
  const h = makeHarness(FakeDHT, { onFatal: (e) => { fatalErr = e } })

  // Feed an invalid frame header (unknown frame type 0x99).
  const bad = b4a.alloc(9)
  bad[0] = 0x99
  h.sendToWorklet(bad)

  const fatalMsg = await h.waitControl((m) => m.op === 'fatal')
  assert.equal(fatalMsg.op, 'fatal')
  assert.match(fatalMsg.message, /unknown/i)

  // Allow shutdown().finally() microtasks to run.
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(h.workletIpc.ended, true, 'IPC must end on fatal')
  assert.equal(h.workletIpc.destroyed, true, 'IPC must be destroyed on fatal')
  assert.ok(fatalErr instanceof Error, 'onFatal callback must be invoked')
})

test('Item D: overlapping slow suspend followed by resume serializes and ends Active', async () => {
  let releaseSuspend
  const suspendGate = new Promise((resolve) => { releaseSuspend = resolve })
  const FakeDHT = makeFakeDhtClass({
    onSuspend: () => suspendGate
  })
  const h = makeHarness(FakeDHT)
  const opened = await h.openStream(1)
  assert.equal(opened.op, 'opened')
  const dht = FakeDHT.instances[0]

  // Start slow suspend, then immediately request resume before suspend completes.
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1 }))
  await new Promise((r) => setTimeout(r, 10))
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1 }))

  // Release the slow suspend; resume MUST run strictly after suspend finishes.
  releaseSuspend()
  await h.waitControl((m) => m.op === 'resumed')

  assert.equal(dht.suspended, false, 'DHT must end resumed, never stuck suspended')
  assert.equal(h.host.stats().suspended, false)
  assert.deepEqual(dht.lifecycleEvents, [
    'suspend:start',
    'suspend:end',
    'resume:start',
    'resume:end'
  ])
  // Under the Delta-3 lifecycle invariant, every IPC request produces exactly one ack
  // (superseded suspend is acked immediately; Rust matches exact `(generation, req_id)`).
  assert.equal(h.controls.filter((m) => m.op === 'suspended').length, 1)
  assert.equal(h.controls.filter((m) => m.op === 'resumed').length, 1)

  // Native Bare suspend/resume with emitAck: false must not emit IPC ack frames.
  await h.host.resume({ emitAck: false })
  assert.equal(h.controls.filter((m) => m.op === 'resumed').length, 1)

  await h.host.shutdown()
})

test('Item J: 8 MiB global buffer cap enforces host->peer (TX) multi-stream saturation', async () => {
  const FakeDHT = makeFakeDhtClass({
    // Every peer stalls writes (udx.write returns false, never draining until triggered).
    onConnect: () => makeFakeUdx({ writeReturns: false })
  })
  const h = makeHarness(FakeDHT)

  const chunk64k = b4a.alloc(MAX_FRAME_PAYLOAD, 0x55)
  let hitCapReset = false
  let hitCapOpenReject = false

  // Try to push 40 streams * 256 KiB = 10 MiB (> 8 MiB cap).
  for (let sid = 1; sid <= 40; sid++) {
    const rep = await h.openStream(sid)
    if (rep.op === 'open_error') {
      assert.equal(rep.code, 'BUFFER_LIMIT')
      hitCapOpenReject = true
      break
    }
    assert.equal(rep.op, 'opened')
    for (let k = 0; k < 4; k++) {
      h.sendToWorklet(encodeFrame(FrameType.DATA, sid, chunk64k))
      assert.ok(
        h.host.stats().globalBufferedBytes <= GLOBAL_WORKLET_BUFFER_CAP,
        `globalBufferedBytes ${h.host.stats().globalBufferedBytes} exceeded 8 MiB cap`
      )
      if (h.resets.length > 0) {
        hitCapReset = true
        break
      }
    }
    if (hitCapReset) break
  }

  assert.ok(
    hitCapReset || hitCapOpenReject,
    'pushing > 8 MiB across backpressured TX streams must trigger cap enforcement'
  )
  assert.ok(h.host.stats().globalBufferedBytes <= GLOBAL_WORKLET_BUFFER_CAP)

  // Draining a buffered UDX stream must release globalBufferedBytes and emit deferred WINDOW_UPDATE.
  const firstUdx = FakeDHT.instances[0].connects[0].udx
  const beforeDrain = h.host.stats().globalBufferedBytes
  firstUdx.emit('drain')
  assert.ok(h.host.stats().globalBufferedBytes < beforeDrain, 'drain must release TX buffer accounting')
  assert.ok(h.windowUpdates.some((w) => w.streamId === 1), 'drain must grant WINDOW_UPDATE')

  await h.host.shutdown()
})

test('Item J: 8 MiB global buffer cap enforces peer->host (RX) saturation', async () => {
  const FakeDHT = makeFakeDhtClass()
  const h = makeHarness(FakeDHT)

  const chunk64k = b4a.alloc(MAX_FRAME_PAYLOAD, 0x33)
  let resetSeen = false

  // Each stream consumes its 256 KiB direct sendCredit, then queues inbound data in worklet memory.
  for (let sid = 1; sid <= 40; sid++) {
    const rep = await h.openStream(sid)
    if (rep.op === 'open_error') {
      assert.equal(rep.code, 'BUFFER_LIMIT')
      resetSeen = true
      break
    }
    const udx = FakeDHT.instances[0].connects[sid - 1].udx
    // Send 512 KiB per stream (256 KiB sent directly + 256 KiB queued in worklet).
    for (let k = 0; k < 8; k++) {
      udx.emit('data', chunk64k)
      assert.ok(h.host.stats().globalBufferedBytes <= GLOBAL_WORKLET_BUFFER_CAP)
      if (h.resets.length > 0) {
        resetSeen = true
        break
      }
    }
    if (resetSeen) break
  }

  assert.ok(resetSeen, 'RX saturation > 8 MiB must reset or reject')
  await h.host.shutdown()
})

test('Item R: close_gateway isolates streams by gateway_id', async () => {
  const FakeDHT = makeFakeDhtClass()
  const h = makeHarness(FakeDHT)

  assert.equal((await h.openStream(1, { gatewayId: 'gw-A' })).op, 'opened')
  assert.equal((await h.openStream(2, { gatewayId: 'gw-B' })).op, 'opened')
  const [cA, cB] = FakeDHT.instances[0].connects

  h.sendToWorklet(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: 'gw-A' }))
  assert.equal(cA.udx.destroyed, true, 'gw-A stream must be destroyed')
  assert.equal(cB.udx.destroyed, false, 'gw-B stream must remain open')
  assert.equal(h.host.stats().streamCount, 1)

  // gw-B can still send & receive data.
  h.sendToWorklet(encodeFrame(FrameType.DATA, 2, b4a.from('still-alive')))
  assert.equal(cB.udx.writes.length, 1)
  assert.equal(b4a.toString(cB.udx.writes[0], 'utf8'), 'still-alive')

  await h.host.shutdown()
})

test('Item R: open while suspended returns SUSPENDED and succeeds after resume', async () => {
  const FakeDHT = makeFakeDhtClass()
  const h = makeHarness(FakeDHT)

  await h.host.suspend({ emitAck: true })
  const errRep = await h.openStream(1)
  assert.equal(errRep.op, 'open_error')
  assert.equal(errRep.code, 'SUSPENDED')

  await h.host.resume({ emitAck: true })
  const okRep = await h.openStream(2)
  assert.equal(okRep.op, 'opened')

  await h.host.shutdown()
})

test('Item R: MAX_CONCURRENT_STREAMS (128) rejects 129th stream with BUFFER_LIMIT', async () => {
  const FakeDHT = makeFakeDhtClass()
  const h = makeHarness(FakeDHT)

  for (let sid = 1; sid <= 128; sid++) {
    const rep = await h.openStream(sid)
    assert.equal(rep.op, 'opened', `stream ${sid} should open`)
  }
  const rep129 = await h.openStream(129)
  assert.equal(rep129.op, 'open_error')
  assert.equal(rep129.code, 'BUFFER_LIMIT')

  await h.host.shutdown()
})

test('Item R: IPC write backpressure pauses UDX and flushes cleanly on drain', async () => {
  let allowWrite = true
  const FakeDHT = makeFakeDhtClass()
  const h = makeHarness(FakeDHT, { ipcWriteOk: () => allowWrite })

  assert.equal((await h.openStream(1)).op, 'opened')
  const udx = FakeDHT.instances[0].connects[0].udx

  // Trigger IPC backpressure on first data frame, then push a second chunk while backpressured.
  allowWrite = false
  udx.emit('data', b4a.from('chunk-1'))
  udx.emit('data', b4a.from('chunk-2'))

  assert.equal(udx.paused, true, 'UDX stream must pause under IPC backpressure')
  assert.ok(h.host.stats().globalBufferedBytes > 0, 'chunk-2 must be queued')
  assert.equal(h.dataFrames.length, 1)

  // Signal IPC drain -> queued chunk flushes and UDX resumes.
  allowWrite = true
  h.workletIpc.emit('drain')
  assert.equal(h.dataFrames.length, 2)
  assert.equal(b4a.toString(h.dataFrames[1].payload, 'utf8'), 'chunk-2')
  assert.equal(udx.paused, false, 'UDX stream must resume after IPC drain')
  assert.equal(h.host.stats().globalBufferedBytes, 0)

  // Also check window refill resumes paused stream cleanly.
  h.sendToWorklet(encodeWindowUpdate(1, 65536))
  await h.host.shutdown()
})

test('Item R: multi-bootstrap dhtPool isolates distinct bootstrap lists', async () => {
  const FakeDHT = makeFakeDhtClass()
  const h = makeHarness(FakeDHT)

  assert.equal((await h.openStream(1, { bootstrap: ['127.0.0.1:49737'] })).op, 'opened')
  assert.equal((await h.openStream(2, { bootstrap: ['127.0.0.1:49738'] })).op, 'opened')
  assert.equal((await h.openStream(3, { bootstrap: ['127.0.0.1:49737'] })).op, 'opened')
  assert.equal((await h.openStream(4)).op, 'opened')

  assert.equal(h.host.stats().dhtCount, 3, 'two distinct explicit bootstraps + one default pool')
  assert.equal(FakeDHT.instances.length, 3)
  assert.deepEqual(FakeDHT.instances[0].opts.bootstrap, [{ host: '127.0.0.1', port: 49737 }])
  assert.deepEqual(FakeDHT.instances[1].opts.bootstrap, [{ host: '127.0.0.1', port: 49738 }])
  assert.equal(FakeDHT.instances[0].connects.length, 2, 'reuses DHT for identical bootstrap list')
  assert.equal(FakeDHT.instances[1].connects.length, 1)
  assert.equal(FakeDHT.instances[2].connects.length, 1)

  await h.host.shutdown()
})

test('Round-3 Item 6: half-close retains stream ownership and TX buffer accounting until udx finishes', async () => {
  const FakeDHT = makeFakeDhtClass({
    onConnect: () => makeFakeUdx({ writeReturns: false })
  })
  const h = makeHarness(FakeDHT)

  assert.equal((await h.openStream(1, { gatewayId: 'gw-half' })).op, 'opened')
  const udx1 = FakeDHT.instances[0].connects[0].udx
  const chunk64k = b4a.alloc(MAX_FRAME_PAYLOAD, 0x42)

  // Write backpressured TX data, then send BOTH host EOF and peer EOF while udx write is still buffered!
  h.sendToWorklet(encodeFrame(FrameType.DATA, 1, chunk64k))
  h.sendToWorklet(encodeEof(1))
  udx1.emit('end')

  // Ownership and buffer accounting MUST stay intact until `udx` emits `finish` (or `close`).
  assert.equal(h.host.stats().streamCount, 1, 'stream must remain tracked until udx write finishes')
  assert.equal(
    h.host.stats().globalBufferedBytes,
    MAX_FRAME_PAYLOAD,
    'TX buffer bytes must remain accounted until udx write finishes'
  )

  // `close_gateway` must STILL find and destroy this half-closed stream while writes are pending!
  h.sendToWorklet(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: 'gw-half' }))
  assert.equal(udx1.destroyed, true, 'close_gateway must destroy half-closed stream with pending writes')
  assert.equal(h.host.stats().streamCount, 0)
  assert.equal(h.host.stats().globalBufferedBytes, 0)

  // Second stream: verify emitting `finish` cleanly releases both accounting and stream ownership.
  assert.equal((await h.openStream(2, { gatewayId: 'gw-half-2' })).op, 'opened')
  const udx2 = FakeDHT.instances[0].connects[1].udx
  h.sendToWorklet(encodeFrame(FrameType.DATA, 2, chunk64k))
  h.sendToWorklet(encodeEof(2))
  udx2.emit('end')
  assert.equal(h.host.stats().streamCount, 1)
  assert.equal(h.host.stats().globalBufferedBytes, MAX_FRAME_PAYLOAD)

  udx2.emit('finish')
  assert.equal(h.host.stats().streamCount, 0, 'stream cleans up once udx emits finish')
  assert.equal(h.host.stats().globalBufferedBytes, 0, 'TX bytes released on finish')

  // Round-4 Item 5: udx `close` without `finish` after peer `end` with backpressured TX data
  // MUST release the stream slot and globalBufferedBytes (and notify host with RESET), and
  // emitting `finish` + `close` together MUST remain idempotent.
  assert.equal((await h.openStream(3, { gatewayId: 'gw-half-3' })).op, 'opened')
  const udx3 = FakeDHT.instances[0].connects[2].udx
  h.sendToWorklet(encodeFrame(FrameType.DATA, 3, chunk64k))
  h.sendToWorklet(encodeEof(3))
  udx3.emit('end')
  assert.equal(h.host.stats().streamCount, 1)
  assert.equal(h.host.stats().globalBufferedBytes, MAX_FRAME_PAYLOAD)

  udx3.emit('close')
  assert.equal(h.host.stats().streamCount, 0, 'stream must not leak on close without finish')
  assert.equal(h.host.stats().globalBufferedBytes, 0, 'TX bytes must be released on close without finish')
  assert.ok(
    h.resets.some((r) => r.streamId === 3),
    'host must receive RESET when udx closes before backpressured writes finish'
  )

  // Emitting close after finish is idempotent (no negative accounting or spurious RESET).
  assert.equal((await h.openStream(4, { gatewayId: 'gw-half-4' })).op, 'opened')
  const udx4 = FakeDHT.instances[0].connects[3].udx
  h.sendToWorklet(encodeFrame(FrameType.DATA, 4, chunk64k))
  h.sendToWorklet(encodeEof(4))
  udx4.emit('end')
  udx4.emit('finish')
  udx4.emit('close')
  assert.equal(h.host.stats().streamCount, 0)
  assert.equal(h.host.stats().globalBufferedBytes, 0)
  assert.equal(
    h.resets.some((r) => r.streamId === 4),
    false,
    'clean finish + close must not send RESET'
  )

  await h.host.shutdown()
})

test('Delta Item 1: suspend/resume echo exact req_id once per IPC request across overlaps', async () => {
  let releaseFirstResume = null
  const FakeDHT = makeFakeDhtClass({
    onResume: () => {
      if (!releaseFirstResume) {
        return new Promise((resolve) => { releaseFirstResume = resolve })
      }
      return Promise.resolve()
    }
  })
  const h = makeHarness(FakeDHT)
  await h.waitControl((m) => m.op === 'ready')
  await h.openStream(1)

  // Send resume(req_id=10) -> suspend(req_id=11) -> resume(req_id=12) while first resume is paused.
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 10 }))
  await new Promise((r) => setTimeout(r, 10))
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 11 }))
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 12 }))
  assert.ok(releaseFirstResume)
  releaseFirstResume()

  const ack = await h.waitControl((m) => m.op === 'resumed' && m.req_id === 12)
  assert.equal(ack.req_id, 12)
  // Every IPC request gets exactly one ack with its exact req_id (superseded ones ack immediately;
  // Rust ignores stale req_ids and matches strictly on `(generation, req_id)`).
  assert.equal(h.controls.filter((m) => m.op === 'resumed' && m.req_id === 10).length, 1)
  assert.equal(h.controls.filter((m) => m.op === 'suspended' && m.req_id === 11).length, 1)
  assert.equal(h.controls.filter((m) => m.op === 'resumed' && m.req_id === 12).length, 1)

  // Standalone suspend echoes its exact req_id.
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 13 }))
  const suspAck = await h.waitControl((m) => m.op === 'suspended' && m.req_id === 13)
  assert.equal(suspAck.req_id, 13)

  await h.host.shutdown()
})

test('Delta Item 2 (real streamx): udx close without finish + non-empty RX queue + late DATA never leaks', async () => {
  const createdStreams = []
  class StreamxFakeDHT {
    static keyPair () {
      return { publicKey: b4a.alloc(32, 1), secretKey: b4a.alloc(64, 2) }
    }
    constructor (opts = {}) { this.opts = opts; this.destroyed = false }
    async ready () {}
    async destroy () { this.destroyed = true }
    connect () {
      let pendingWriteCb = null
      const s = new StreamxDuplex({
        write (data, cb) {
          // Hold TX writes backpressured until predestroy() simulates socket close without finish.
          pendingWriteCb = cb
        },
        predestroy () {
          if (pendingWriteCb) {
            const cb = pendingWriteCb
            pendingWriteCb = null
            cb()
          }
        }
      })
      s.remotePublicKey = b4a.from('aa'.repeat(32), 'hex')
      createdStreams.push(s)
      queueMicrotask(() => s.emit('open'))
      return s
    }
  }

  const h = makeHarness(StreamxFakeDHT)
  await h.waitControl((m) => m.op === 'ready')

  // Case A: Peer sends > 256 KiB (leaving 64 KiB RX tail in outboundQueue), ends read side, and
  // closes WITHOUT finish (destroy()) while NO TX backpressure existed. Late host DATA during
  // synchronous `destroying` AND after `close` while RX is still draining must be dropped silently
  // (no write, no accounting change, NO RESET) so the remaining peer data and EOF still drain
  // cleanly; RESET is emitted only once the stream has drained and closed (Delta-2 Item 2).
  assert.equal((await h.openStream(1, { gatewayId: 'gw-sx-1' })).op, 'opened')
  const sx1 = createdStreams[0]
  sx1.push(b4a.alloc(320 * 1024, 0x41))
  sx1.push(null)
  await new Promise((r) => setTimeout(r, 15))
  assert.equal(h.host.stats().globalBufferedBytes, 64 * 1024, 'Case A: 64 KiB RX tail queued')
  assert.equal(h.eofs.includes(1), false, 'Case A: EOF must wait for RX queue to drain')

  sx1.destroy()
  // Synchronous `destroying` window (before nextTick `close` event sets `destroyed = true`):
  assert.equal(sx1.destroying, true, 'Case A: streamx sets destroying synchronously')
  assert.equal(sx1.destroyed, false, 'Case A: streamx sets destroyed on next tick')
  h.sendToWorklet(encodeFrame(FrameType.DATA, 1, b4a.alloc(MAX_FRAME_PAYLOAD, 0x42)))
  assert.equal(
    h.host.stats().globalBufferedBytes,
    64 * 1024,
    'Case A: late DATA during destroying while RX drains must not bump TX accounting'
  )
  assert.equal(h.host.stats().streamCount, 1, 'Case A: stream must stay alive to drain RX tail')
  assert.equal(
    h.resets.filter((r) => r.streamId === 1).length,
    0,
    'Case A: late DATA during destroying must not RESET while RX tail is queued'
  )

  await new Promise((r) => setTimeout(r, 15))
  assert.equal(sx1.destroyed, true)

  // Post-close late DATA while RX tail is STILL queued: still dropped silently without RESET.
  h.sendToWorklet(encodeFrame(FrameType.DATA, 1, b4a.alloc(MAX_FRAME_PAYLOAD, 0x42)))
  assert.equal(h.host.stats().globalBufferedBytes, 64 * 1024)
  assert.equal(h.host.stats().streamCount, 1)
  assert.equal(h.resets.filter((r) => r.streamId === 1).length, 0)

  // Host refills window -> remaining 64 KiB RX tail + EOF delivered cleanly, then stream cleaned up
  // with a deferred RESET AFTER EOF (because late host DATA was dropped during RX drain, unblocking
  // any host writer that exhausted its send_window — Delta-3 Item 2)!
  h.sendToWorklet(encodeWindowUpdate(1, MAX_FRAME_PAYLOAD))
  const totalRx1 = h.dataFrames
    .filter((f) => f.streamId === 1)
    .reduce((acc, f) => acc + f.payload.byteLength, 0)
  assert.equal(totalRx1, 320 * 1024, 'Case A: all 320 KiB of peer RX data must reach host')
  assert.equal(h.eofs.includes(1), true, 'Case A: peer EOF must be delivered after RX drain')
  assert.equal(h.host.stats().streamCount, 0, 'Case A: stream slot must clean up after RX drain + EOF')
  assert.equal(h.host.stats().globalBufferedBytes, 0, 'Case A: globalBufferedBytes must return to 0')
  assert.equal(
    h.resets.filter((r) => r.streamId === 1 && r.reason === 'stream closed before write could be sent').length,
    1,
    'Case A: deferred RESET must follow EOF when late host DATA was dropped during RX drain'
  )

  // Late DATA AFTER drain + EOF + removal answers with RESET('unknown_stream') and zero leak.
  h.sendToWorklet(encodeFrame(FrameType.DATA, 1, b4a.alloc(MAX_FRAME_PAYLOAD, 0x42)))
  assert.equal(h.host.stats().streamCount, 0)
  assert.equal(h.host.stats().globalBufferedBytes, 0)
  assert.ok(
    h.resets.some((r) => r.streamId === 1 && r.reason === 'unknown_stream'),
    'Case A: late DATA after drain+EOF must answer with RESET(unknown_stream)'
  )

  // Case A2: Clean RX drain after peer close WITHOUT late host DATA must NOT emit RESET.
  assert.equal((await h.openStream(4, { gatewayId: 'gw-sx-4' })).op, 'opened')
  const sx4 = createdStreams[createdStreams.length - 1]
  sx4.push(b4a.alloc(320 * 1024, 0x48))
  sx4.push(null)
  await new Promise((r) => setTimeout(r, 15))
  sx4.destroy()
  await new Promise((r) => setTimeout(r, 15))
  h.sendToWorklet(encodeWindowUpdate(4, MAX_FRAME_PAYLOAD))
  assert.equal(h.eofs.includes(4), true)
  assert.equal(h.host.stats().streamCount, 0)
  assert.equal(h.host.stats().globalBufferedBytes, 0)
  assert.equal(h.resets.filter((r) => r.streamId === 4).length, 0, 'Case A2: clean drain with no dropped DATA must not RESET')

  // Case B: Same real streamx Duplex WITH backpressured TX data AND non-empty RX queue when udx closes!
  assert.equal((await h.openStream(2, { gatewayId: 'gw-sx-2' })).op, 'opened')
  const sx2 = createdStreams[createdStreams.length - 1]
  for (let i = 0; i < 4; i++) {
    h.sendToWorklet(encodeFrame(FrameType.DATA, 2, b4a.alloc(MAX_FRAME_PAYLOAD, 0x43)))
  }
  assert.ok(h.host.stats().globalBufferedBytes > 0, 'Case B: backpressured TX must be accounted')
  sx2.push(b4a.alloc(320 * 1024, 0x44))
  sx2.push(null)
  await new Promise((r) => setTimeout(r, 15))
  sx2.destroy()
  await new Promise((r) => setTimeout(r, 15))

  // Immediately cleaned up on close (even with non-empty RX queue) because TX writes did not finish!
  assert.equal(h.host.stats().streamCount, 0, 'Case B: stream must clean up immediately on close with unflushed TX')
  assert.equal(h.host.stats().globalBufferedBytes, 0, 'Case B: all TX + RX buffer accounting must be released')
  assert.ok(h.resets.some((r) => r.streamId === 2), 'Case B: host must receive RESET')

  // Any further late DATA to removed stream 2 is dropped and answered with RESET without leaking.
  const resetsBefore = h.resets.filter((r) => r.streamId === 2).length
  h.sendToWorklet(encodeFrame(FrameType.DATA, 2, b4a.alloc(MAX_FRAME_PAYLOAD, 0x45)))
  assert.equal(h.host.stats().streamCount, 0)
  assert.equal(h.host.stats().globalBufferedBytes, 0)
  assert.ok(h.resets.filter((r) => r.streamId === 2).length > resetsBefore)

  // Case C: Peer ended and ALL RX data + EOF were already delivered, then udx.destroy() sets
  // `destroying = true` synchronously -> late DATA during `destroying` immediately RESETs cleanly.
  assert.equal((await h.openStream(3, { gatewayId: 'gw-sx-3' })).op, 'opened')
  const sx3 = createdStreams[createdStreams.length - 1]
  sx3.push(b4a.alloc(1024, 0x46))
  sx3.push(null)
  await new Promise((r) => setTimeout(r, 15))
  assert.equal(h.eofs.includes(3), true)
  sx3.destroy()
  assert.equal(sx3.destroying, true)
  assert.equal(sx3.destroyed, false)
  h.sendToWorklet(encodeFrame(FrameType.DATA, 3, b4a.alloc(MAX_FRAME_PAYLOAD, 0x47)))
  assert.equal(h.host.stats().streamCount, 0, 'Case C: destroying stream with drained RX must RESET immediately')
  assert.equal(h.host.stats().globalBufferedBytes, 0)
  assert.ok(h.resets.some((r) => r.streamId === 3))

  await h.host.shutdown()
})

test('Delta-2 Item 1: native suspend/resume hooks never suppress IPC req_id acks (all orders)', async () => {
  let resumeGate = null
  let suspendGate = null
  let onResumeEntered = null
  let onSuspendEntered = null

  const FakeDHT = makeFakeDhtClass({
    onResume: async () => {
      if (onResumeEntered) {
        const cb = onResumeEntered
        onResumeEntered = null
        cb()
      }
      if (resumeGate) {
        const g = resumeGate
        resumeGate = null
        await g
      }
    },
    onSuspend: async () => {
      if (onSuspendEntered) {
        const cb = onSuspendEntered
        onSuspendEntered = null
        cb()
      }
      if (suspendGate) {
        const g = suspendGate
        suspendGate = null
        await g
      }
    }
  })

  const h = makeHarness(FakeDHT)
  assert.equal((await h.openStream(1)).op, 'opened')

  // 1a. IPC resume(req_id=101) followed by native host.resume({emitAck:false}) WHILE dht.resume() is pending.
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 100 }))
  await h.waitControl((m) => m.op === 'suspended' && m.req_id === 100)

  let releaseResume
  resumeGate = new Promise((resolve) => { releaseResume = resolve })
  const enteredResume1 = new Promise((resolve) => { onResumeEntered = resolve })
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 101 }))
  await enteredResume1
  // Native Bare.on('resume') fires mid-dht.resume()!
  h.host.resume({ emitAck: false })
  releaseResume()
  const ack101 = await h.waitControl((m) => m.op === 'resumed' && m.req_id === 101, 500)
  assert.equal(ack101.req_id, 101)

  // 1b. IPC resume(req_id=103) followed by native host.resume({emitAck:false}) on the SAME tick.
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 102 }))
  await h.waitControl((m) => m.op === 'suspended' && m.req_id === 102)
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 103 }))
  h.host.resume({ emitAck: false })
  const ack103 = await h.waitControl((m) => m.op === 'resumed' && m.req_id === 103, 500)
  assert.equal(ack103.req_id, 103)

  // 2a. Native host.resume({emitAck:false}) BEFORE IPC resume(req_id=105) while dht.resume() is pending.
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 104 }))
  await h.waitControl((m) => m.op === 'suspended' && m.req_id === 104)
  let releaseNativeResume
  resumeGate = new Promise((resolve) => { releaseNativeResume = resolve })
  const enteredNativeResume = new Promise((resolve) => { onResumeEntered = resolve })
  h.host.resume({ emitAck: false })
  await enteredNativeResume
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 105 }))
  releaseNativeResume()
  const ack105 = await h.waitControl((m) => m.op === 'resumed' && m.req_id === 105, 500)
  assert.equal(ack105.req_id, 105)

  // 2b. Native host.resume({emitAck:false}) BEFORE IPC resume(req_id=107) on the SAME tick.
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 106 }))
  await h.waitControl((m) => m.op === 'suspended' && m.req_id === 106)
  h.host.resume({ emitAck: false })
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 107 }))
  const ack107 = await h.waitControl((m) => m.op === 'resumed' && m.req_id === 107, 500)
  assert.equal(ack107.req_id, 107)

  // 3a. IPC suspend(req_id=108) followed by native host.suspend({emitAck:false}) WHILE dht.suspend() is pending.
  let releaseSuspend
  suspendGate = new Promise((resolve) => { releaseSuspend = resolve })
  const enteredSuspend1 = new Promise((resolve) => { onSuspendEntered = resolve })
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 108 }))
  await enteredSuspend1
  h.host.suspend({ emitAck: false })
  releaseSuspend()
  const ack108 = await h.waitControl((m) => m.op === 'suspended' && m.req_id === 108, 500)
  assert.equal(ack108.req_id, 108)

  // 3b. IPC suspend(req_id=110) followed by native host.suspend({emitAck:false}) on the SAME tick.
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 109 }))
  await h.waitControl((m) => m.op === 'resumed' && m.req_id === 109)
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 110 }))
  h.host.suspend({ emitAck: false })
  const ack110 = await h.waitControl((m) => m.op === 'suspended' && m.req_id === 110, 500)
  assert.equal(ack110.req_id, 110)

  // 4a. Native host.suspend({emitAck:false}) BEFORE IPC suspend(req_id=112) while dht.suspend() is pending.
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 111 }))
  await h.waitControl((m) => m.op === 'resumed' && m.req_id === 111)
  let releaseNativeSuspend
  suspendGate = new Promise((resolve) => { releaseNativeSuspend = resolve })
  const enteredNativeSuspend = new Promise((resolve) => { onSuspendEntered = resolve })
  h.host.suspend({ emitAck: false })
  await enteredNativeSuspend
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 112 }))
  releaseNativeSuspend()
  const ack112 = await h.waitControl((m) => m.op === 'suspended' && m.req_id === 112, 500)
  assert.equal(ack112.req_id, 112)

  // 4b. Native host.suspend({emitAck:false}) BEFORE IPC suspend(req_id=114) on the SAME tick.
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 113 }))
  await h.waitControl((m) => m.op === 'resumed' && m.req_id === 113)
  h.host.suspend({ emitAck: false })
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 114 }))
  const ack114 = await h.waitControl((m) => m.op === 'suspended' && m.req_id === 114, 500)
  assert.equal(ack114.req_id, 114)

  // Verify no spurious req_id-less lifecycle acks were emitted by native hooks.
  assert.equal(
    h.controls.some((m) => (m.op === 'resumed' || m.op === 'suspended') && m.req_id === undefined),
    false,
    'native emitAck:false hooks must never emit lifecycle acks'
  )

  await h.host.shutdown()
})

test('Delta-3 Item 1: opposite-direction native hooks mid-dht apply never swallow IPC ack', async () => {
  let resumeGate = null
  let suspendGate = null
  let onResumeEntered = null
  let onSuspendEntered = null

  const FakeDHT = makeFakeDhtClass({
    onResume: async () => {
      if (onResumeEntered) {
        const cb = onResumeEntered
        onResumeEntered = null
        cb()
      }
      if (resumeGate) {
        const g = resumeGate
        resumeGate = null
        await g
      }
    },
    onSuspend: async () => {
      if (onSuspendEntered) {
        const cb = onSuspendEntered
        onSuspendEntered = null
        cb()
      }
      if (suspendGate) {
        const g = suspendGate
        suspendGate = null
        await g
      }
    }
  })

  const h = makeHarness(FakeDHT)
  assert.equal((await h.openStream(1)).op, 'opened')
  const dht = FakeDHT.instances[0]

  // Codex/Agy exact repro: IPC resume(201) starts dht.resume() -> native suspend arrives ->
  // dht.resume() completes while desiredSuspended=true -> native resume restores Active.
  // IPC resume(201) MUST emit exactly one resumed(req_id=201) ack and DHT MUST end Active!
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 200 }))
  await h.waitControl((m) => m.op === 'suspended' && m.req_id === 200)

  let releaseResume
  resumeGate = new Promise((resolve) => { releaseResume = resolve })
  const resumeEntered = new Promise((resolve) => { onResumeEntered = resolve })
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 201 }))
  await resumeEntered

  // Opposite-direction native suspend arrives while dht.resume() is pending!
  h.host.suspend({ emitAck: false })
  // dht.resume() completes while desiredSuspended === true.
  releaseResume()
  await new Promise((r) => setTimeout(r, 10))
  // Native resume restores Active.
  await h.host.resume({ emitAck: false })

  const ack201 = await h.waitControl((m) => m.op === 'resumed' && m.req_id === 201, 500)
  assert.equal(ack201.req_id, 201)
  assert.equal(h.controls.filter((m) => m.op === 'resumed' && m.req_id === 201).length, 1)
  assert.equal(dht.suspended, false, 'DHT must converge to Active')
  assert.equal(h.host.stats().suspended, false)

  // Symmetric case: IPC suspend(202) starts dht.suspend() -> native resume arrives ->
  // dht.suspend() completes while desiredSuspended=false -> native suspend restores Suspended.
  let releaseSuspend
  suspendGate = new Promise((resolve) => { releaseSuspend = resolve })
  const suspendEntered = new Promise((resolve) => { onSuspendEntered = resolve })
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 202 }))
  await suspendEntered

  h.host.resume({ emitAck: false })
  releaseSuspend()
  await new Promise((r) => setTimeout(r, 10))
  await h.host.suspend({ emitAck: false })

  const ack202 = await h.waitControl((m) => m.op === 'suspended' && m.req_id === 202, 500)
  assert.equal(ack202.req_id, 202)
  assert.equal(h.controls.filter((m) => m.op === 'suspended' && m.req_id === 202).length, 1)
  assert.equal(dht.suspended, true, 'DHT must converge to Suspended')
  assert.equal(h.host.stats().suspended, true)

  await h.host.shutdown()
})

test('Delta-3 Item 1 (exhaustive): all length 1..5 interleavings of IPC/native/DHT obey lifecycle invariants', async () => {
  const flushMicrotasks = async () => {
    for (let i = 0; i < 6; i++) await Promise.resolve()
  }

  // Operations:
  // 0: IR (IPC resume), 1: IS (IPC suspend), 2: NR (native resume), 3: NS (native suspend), 4: DC (DHT completion)
  const OPS = ['IR', 'IS', 'NR', 'NS', 'DC']
  let totalChecked = 0

  async function runSequence (seq) {
    const pendingDht = []
    let inFlight = 0
    let maxConcurrent = 0
    let dhtInstance = null

    class DeterministicDHT {
      static keyPair () {
        return { publicKey: b4a.alloc(32, 1), secretKey: b4a.alloc(64, 2) }
      }
      constructor () {
        this.suspended = false
        this.destroyed = false
        dhtInstance = this
      }
      async ready () {}
      async destroy () { this.destroyed = true }
      connect () {
        const udx = makeFakeUdx()
        queueMicrotask(() => udx.emit('open'))
        return udx
      }
      suspend () {
        inFlight++
        if (inFlight > maxConcurrent) maxConcurrent = inFlight
        return new Promise((resolve) => {
          pendingDht.push(() => {
            this.suspended = true
            inFlight--
            resolve()
          })
        })
      }
      resume () {
        inFlight++
        if (inFlight > maxConcurrent) maxConcurrent = inFlight
        return new Promise((resolve) => {
          pendingDht.push(() => {
            this.suspended = false
            inFlight--
            resolve()
          })
        })
      }
    }

    const h = makeHarness(DeterministicDHT)
    // Open one stream synchronously (microtask) so dhtPool contains `dhtInstance`.
    h.sendToWorklet(encodeControl({
      op: 'open',
      proto: 1,
      req_id: 9999,
      stream_id: 1,
      gateway_id: 'gw-ex',
      target_key: 'a'.repeat(64),
      device_seed: 'b'.repeat(64),
      timeout_ms: 5000
    }))
    await flushMicrotasks()
    assert.ok(dhtInstance, 'DHT must be instantiated before running lifecycle sequence')

    const expectedAcks = new Map() // reqId -> 'resumed' | 'suspended'
    let nextReqId = 1
    let lastDesired = false

    for (const op of seq) {
      switch (op) {
        case 0: { // IR
          const id = nextReqId++
          expectedAcks.set(id, 'resumed')
          lastDesired = false
          h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: id }))
          break
        }
        case 1: { // IS
          const id = nextReqId++
          expectedAcks.set(id, 'suspended')
          lastDesired = true
          h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: id }))
          break
        }
        case 2: // NR
          lastDesired = false
          h.host.resume({ emitAck: false })
          break
        case 3: // NS
          lastDesired = true
          h.host.suspend({ emitAck: false })
          break
        case 4: // DC
          await flushMicrotasks()
          if (pendingDht.length > 0) {
            pendingDht.shift()()
            await flushMicrotasks()
          }
          break
      }
    }

    // Drain any remaining DHT completions to quiescence.
    await flushMicrotasks()
    let guard = 0
    while (pendingDht.length > 0) {
      assert.ok(++guard < 64, `non-terminating lifecycle loop for seq ${seq.map((i) => OPS[i]).join(',')}`)
      pendingDht.shift()()
      await flushMicrotasks()
    }

    const label = seq.map((i) => OPS[i]).join('->')
    const lifecycleAcks = h.controls.filter((m) => m.op === 'resumed' || m.op === 'suspended')
    assert.equal(
      lifecycleAcks.length,
      expectedAcks.size,
      `[${label}] expected ${expectedAcks.size} acks, got ${JSON.stringify(lifecycleAcks)}`
    )
    const seen = new Map()
    for (const ack of lifecycleAcks) {
      assert.equal(typeof ack.req_id, 'number', `[${label}] ack missing req_id: ${JSON.stringify(ack)}`)
      assert.equal(ack.op, expectedAcks.get(ack.req_id), `[${label}] wrong ack op for req_id ${ack.req_id}`)
      seen.set(ack.req_id, (seen.get(ack.req_id) || 0) + 1)
    }
    for (const [id] of expectedAcks) {
      assert.equal(seen.get(id), 1, `[${label}] req_id ${id} must be acked exactly once`)
    }
    assert.equal(dhtInstance.suspended, lastDesired, `[${label}] final DHT state must equal last desired`)
    assert.equal(h.host.stats().suspended, lastDesired, `[${label}] final stats.suspended must equal last desired`)
    assert.ok(maxConcurrent <= 1, `[${label}] DHT lifecycle calls must never overlap (max=${maxConcurrent})`)

    await h.host.shutdown()
    totalChecked++
  }

  // Enumerate ALL sequences of lengths 1..=5 over {IR, IS, NR, NS, DC} (3,905 total).
  const seq = []
  async function enumerate (maxLen) {
    if (seq.length === maxLen) {
      await runSequence(seq)
      return
    }
    for (let op = 0; op < 5; op++) {
      seq.push(op)
      await enumerate(maxLen)
      seq.pop()
    }
  }
  for (let len = 1; len <= 5; len++) {
    await enumerate(len)
  }
  assert.equal(totalChecked, 5 + 25 + 125 + 625 + 3125)
})

function makeMockDhtClass ({ init = null, connect }) {
  return class MockDHT {
    static keyPair (seed) {
      return { publicKey: b4a.from(seed), secretKey: b4a.alloc(64, 1) }
    }
    constructor (opts) {
      this.opts = opts
      if (init) init(this, opts)
    }
    async ready () {}
    async destroy () {}
    async suspend () {}
    async resume () {}
    connect (target, opts) {
      return connect.call(this, target, opts)
    }
  }
}

test('Mobile resilience: Wi-Fi / non-randomized NAT never inherits random-punch cooldown or active punch', async () => {
  const keyA = 'a'.repeat(64)
  const keyB = 'b'.repeat(64)
  const keyC = 'c'.repeat(64)
  const calls = []
  let dhtInstance = null

  const WifiCooldownDHT = makeMockDhtClass({
    init (self) {
      self.bootstrapped = true
      self.randomized = false
      self._randomPunchInterval = 20000
      self._randomPunches = 1 // active random punch on another peer
      self._randomPunchLimit = 1
      self._lastRandomPunch = Date.now() // fresh 20 s cooldown active
      dhtInstance = self
    },
    connect (target, opts) {
      const hex = b4a.toString(target, 'hex')
      calls.push({ hex, opts })
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      queueMicrotask(() => {
        // Consistent punch (remote=2, local=2) must proceed immediately even during active punch/cooldown.
        if (hex === keyB) {
          assert.equal(opts.holepunch(2, 2, [], []), true, 'consistent punch must not wait for random-punch cooldown')
        }
        udx.emit('open')
      })
      return udx
    }
  })

  const h = makeHarness(WifiCooldownDHT, { hostOptions: { randomPunchIntervalMs: 20000 } })

  // Open gateway B while randomized=false, _randomPunches=1, and _lastRandomPunch=now:
  // dht.connect MUST be invoked synchronously (0 ms wait) and open immediately!
  const pB = h.openStream(1, { gatewayId: 'gw-b', targetKey: keyB, timeoutMs: 2000 })
  assert.equal(calls.length, 1, 'dht.connect must be called synchronously on Wi-Fi even during cooldown')
  assert.equal(calls[0].hex, keyB)
  assert.equal((await pB).op, 'opened')

  // Simulate network transition: cellular randomized NAT with fresh cooldown switches to Wi-Fi.
  dhtInstance.randomized = true
  dhtInstance._lastRandomPunch = Date.now()
  dhtInstance._randomPunches = 0
  dhtInstance.randomized = false
  const pC = h.openStream(2, { gatewayId: 'gw-c', targetKey: keyC, timeoutMs: 2000 })
  assert.equal(calls.length, 2, 'fresh dial after network transition must start synchronously')
  assert.equal((await pC).op, 'opened')

  // Hanging peer A never blocks healthy peer B (no pre-dial serialization).
  const HangingDHT = makeMockDhtClass({
    init (self) { self.randomized = true },
    connect (target) {
      const hex = b4a.toString(target, 'hex')
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      if (hex !== keyA) queueMicrotask(() => udx.emit('open'))
      return udx
    }
  })
  const hHang = makeHarness(HangingDHT)
  hHang.sendToWorklet(encodeControl({
    op: 'open', proto: 1, req_id: 1, stream_id: 1, gateway_id: 'gw-a',
    target_key: keyA, device_seed: '1'.repeat(64), timeout_ms: 2000
  }))
  const pFastB = hHang.openStream(2, { gatewayId: 'gw-b', targetKey: keyB, timeoutMs: 2000 })
  assert.equal((await pFastB).op, 'opened', 'healthy peer must open immediately while offline peer hangs')
  hHang.sendToWorklet(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: 'gw-a' }))
  await hHang.host.shutdown()
  await h.host.shutdown()
})

test('Mobile resilience: shouldReuseSocket skips non-pooled dht.socket routes and keeps pooled routes', async () => {
  const keyDirect = 'a'.repeat(64)
  const keyPooled = 'b'.repeat(64)
  const dhtSocket = { kind: 'dht.socket' }
  const pooledSocket = { kind: 'pooled.socket' }
  const routes = new Map([
    [keyDirect, { socket: dhtSocket }],
    [keyPooled, { socket: pooledSocket }]
  ])
  const seenOpts = new Map()

  const SocketPoolDHT = makeMockDhtClass({
    init (self) {
      self.socket = dhtSocket
      self._socketPool = {
        routes: { get: (buf) => routes.get(b4a.toString(buf, 'hex')) || null },
        lookup: (sock) => (sock === pooledSocket ? { socket: pooledSocket } : null)
      }
    },
    connect (target, opts) {
      const hex = b4a.toString(target, 'hex')
      seenOpts.set(hex, opts)
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      queueMicrotask(() => udx.emit('open'))
      return udx
    }
  })

  const h = makeHarness(SocketPoolDHT)
  assert.equal((await h.openStream(1, { gatewayId: 'gw-direct', targetKey: keyDirect })).op, 'opened')
  assert.equal((await h.openStream(2, { gatewayId: 'gw-pooled', targetKey: keyPooled })).op, 'opened')

  assert.equal(seenOpts.get(keyDirect).reusableSocket, false, 'non-pooled dht.socket route must pass reusableSocket: false')
  assert.equal(seenOpts.get(keyDirect).pool, null, 'must keep pool: null for N2 identity isolation')
  assert.equal(seenOpts.get(keyPooled).reusableSocket, true, 'pooled SocketRef route must keep reusableSocket: true')
  assert.equal(seenOpts.get(keyPooled).pool, null)
  await h.host.shutdown()
})

test('Mobile resilience: holepunch callback serializes random punches, enforces cooldown, and lets consistent/cached dials pass', async () => {
  const keyA = 'a'.repeat(64)
  const keyB = 'b'.repeat(64)
  const keyFast = 'c'.repeat(64)
  let releasePunchA = null
  let randomPunchEnteredWhileBusy = false
  let punchAFinishedAt = 0
  let punchBStartedAt = 0
  const connects = []

  const PunchGateDHT = makeMockDhtClass({
    init (self) {
      self.randomized = true
      self._randomPunchInterval = 120
      self._randomPunches = 0
      self._randomPunchLimit = 1
      self._lastRandomPunch = 0
    },
    connect (target, opts) {
      const hex = b4a.toString(target, 'hex')
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      connects.push({ hex, opts, udx })
      if (hex === keyFast) {
        // Cached/open/consistent route never needs a random punch -> opens immediately even during A's punch.
        queueMicrotask(() => udx.emit('open'))
      } else if (hex === keyA) {
        queueMicrotask(() => {
          const allowed = opts.holepunch(2, 3, [], [])
          assert.equal(allowed, true, 'first random punch must be admitted')
          this._randomPunches = 1
          releasePunchA = () => {
            this._randomPunches = 0
            this._lastRandomPunch = Date.now()
            punchAFinishedAt = this._lastRandomPunch
            udx.emit('open')
          }
        })
      } else if (hex === keyB) {
        queueMicrotask(() => {
          const allowed = opts.holepunch(2, 3, [], [])
          if (!allowed) {
            udx.emit('error', Object.assign(new Error('Client aborted holepunch'), { code: 'HOLEPUNCH_ABORTED' }))
            return
          }
          if (this._randomPunches > 0 || (this._lastRandomPunch > 0 && Date.now() - this._lastRandomPunch < 110)) {
            randomPunchEnteredWhileBusy = true
          }
          punchBStartedAt = Date.now()
          udx.emit('open')
        })
      }
      return udx
    }
  })

  const h = makeHarness(PunchGateDHT, { hostOptions: { randomPunchIntervalMs: 120 } })

  // 1. Start random-punch dial A and wait until it acquires randomPunchInFlight.
  const pA = h.openStream(1, { gatewayId: 'gw-a', targetKey: keyA, deviceSeed: '1'.repeat(64), timeoutMs: 2000 })
  await new Promise((r) => setTimeout(r, 15))
  assert.equal(h.host.stats().activeRandomPunchCount, 1)
  assert.equal(connects[0].opts.reusableSocket, true)
  assert.equal(connects[0].opts.pool, null)
  assert.ok(b4a.equals(connects[0].opts.keyPair.publicKey, b4a.from('1'.repeat(64), 'hex')))

  // 2. Consistent/cached dial to keyFast opens immediately while A is actively punching!
  assert.equal((await h.openStream(2, { gatewayId: 'gw-fast', targetKey: keyFast })).op, 'opened')

  // 3. Random-punch dial B hits opts.holepunch while A is active, aborts cleanly before roundPunch,
  //    and requeues into dialQueue without entering roundPunch.
  const pB = h.openStream(3, { gatewayId: 'gw-b', targetKey: keyB, timeoutMs: 2000 })
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(randomPunchEnteredWhileBusy, false)
  assert.equal(h.host.stats().queuedDialCount, 1)

  // 4. Release A -> stamps _lastRandomPunch; B waits out the 120 ms cooldown then retries and opens!
  releasePunchA()
  assert.equal((await pA).op, 'opened')
  assert.equal((await pB).op, 'opened')
  assert.equal(randomPunchEnteredWhileBusy, false)
  assert.ok(punchBStartedAt - punchAFinishedAt >= 110, `B punched too early (${punchBStartedAt - punchAFinishedAt}ms)`)
  assert.equal(h.host.stats().activeRandomPunchCount, 0)
  assert.equal(h.host.stats().queuedDialCount, 0)
  await h.host.shutdown()
})

test('Mobile resilience: expiring a queued retry never splices out the next viable queued dial (3-dial regression)', async () => {
  const keyA = 'a'.repeat(64)
  const keyB = 'b'.repeat(64)
  const keyC = 'c'.repeat(64)
  let releaseB = null
  let attemptsA = 0
  let attemptsC = 0

  const ThreeDialDHT = makeMockDhtClass({
    init (self) {
      self.randomized = true
      self._randomPunchInterval = 180
      self._randomPunches = 0
      self._randomPunchLimit = 1
      self._lastRandomPunch = 0
    },
    connect (target, opts) {
      const hex = b4a.toString(target, 'hex')
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      if (hex === keyB) {
        queueMicrotask(() => {
          assert.equal(opts.holepunch(2, 3, [], []), true)
          this._randomPunches = 1
          releaseB = () => {
            this._randomPunches = 0
            this._lastRandomPunch = Date.now()
            udx.emit('open')
          }
        })
      } else if (hex === keyA) {
        attemptsA += 1
        queueMicrotask(() => {
          const allowed = opts.holepunch(2, 3, [], [])
          if (!allowed) {
            udx.emit('error', Object.assign(new Error('HOLEPUNCH_ABORTED'), { code: 'HOLEPUNCH_ABORTED' }))
          } else {
            udx.emit('open')
          }
        })
      } else if (hex === keyC) {
        attemptsC += 1
        queueMicrotask(() => {
          const allowed = opts.holepunch(2, 3, [], [])
          if (!allowed) {
            udx.emit('error', Object.assign(new Error('HOLEPUNCH_ABORTED'), { code: 'HOLEPUNCH_ABORTED' }))
          } else {
            udx.emit('open')
          }
        })
      }
      return udx
    }
  })

  const h = makeHarness(ThreeDialDHT, { hostOptions: { randomPunchIntervalMs: 180 } })

  // 1. B holds randomPunchInFlight; A (short 500ms deadline) and C (2500ms deadline) both requeue in dialQueue.
  const pB = h.openStream(1, { gatewayId: 'gw-b', targetKey: keyB, timeoutMs: 2500 })
  await new Promise((r) => setTimeout(r, 15))
  const pA = h.openStream(2, { gatewayId: 'gw-a', targetKey: keyA, timeoutMs: 500 })
  await new Promise((r) => setTimeout(r, 15))
  const pC = h.openStream(3, { gatewayId: 'gw-c', targetKey: keyC, timeoutMs: 2500 })
  await new Promise((r) => setTimeout(r, 15))
  assert.equal(attemptsA, 1)
  assert.equal(attemptsC, 1)
  assert.equal(h.host.stats().queuedDialCount, 2, 'both A and C must be queued behind active random punch B')

  // Wait ~260ms so when B finishes and sets _lastRandomPunch = now, punchReadyAt (~+198ms)
  // exceeds A's remaining budget, forcing scheduleNextDial to expire A while C sits right behind it.
  await new Promise((r) => setTimeout(r, 260))
  releaseB()

  const [repA, repB, repC] = await Promise.all([pA, pB, pC])
  assert.equal(repB.op, 'opened')
  assert.equal(repA.op, 'open_error')
  assert.equal(repA.code, 'HOLEPUNCH_ABORTED')
  assert.equal(repC.op, 'opened', 'viable C behind expired retry A must NOT be dropped from dialQueue')
  assert.equal(h.host.stats().queuedDialCount, 0)
  assert.equal(h.host.stats().activeRandomPunchCount, 0)
  await h.host.shutdown()
})

test('Mobile resilience: retries HOLEPUNCH_ABORTED, PEER_BUSY (REMOTE_ABORTED code 3), and HOLEPUNCH_PROBE_TIMEOUT within deadline', async () => {
  const attemptsByTarget = new Map()
  const keyAbort = '1'.repeat(64)
  const keyBusy = '2'.repeat(64)
  const keyProbe = '3'.repeat(64)
  const keyTight = '4'.repeat(64)

  const makeRetryDht = (interval) => makeMockDhtClass({
    init (self) {
      self.randomized = true
      self._randomPunchInterval = interval
      self._lastRandomPunch = 0
    },
    connect (target) {
      const hex = b4a.toString(target, 'hex')
      const n = (attemptsByTarget.get(hex) || 0) + 1
      attemptsByTarget.set(hex, n)
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      queueMicrotask(() => {
        if (hex === keyAbort && n === 1) {
          udx.emit('error', Object.assign(new Error('HOLEPUNCH_ABORTED'), { code: 'HOLEPUNCH_ABORTED' }))
        } else if (hex === keyBusy && n === 1) {
          udx.emit('error', Object.assign(new Error('Remote aborted with error code 3'), { code: 'REMOTE_ABORTED' }))
        } else if (hex === keyProbe && n === 1) {
          udx.emit('error', Object.assign(new Error('Holepunch probe timed out'), { code: 'HOLEPUNCH_PROBE_TIMEOUT' }))
        } else if (hex === keyTight) {
          udx.emit('error', Object.assign(new Error('HOLEPUNCH_ABORTED'), { code: 'HOLEPUNCH_ABORTED' }))
        } else {
          udx.emit('open')
        }
      })
      return udx
    }
  })

  const h = makeHarness(makeRetryDht(60), { hostOptions: { randomPunchIntervalMs: 60 } })
  assert.equal((await h.openStream(1, { gatewayId: 'gw-abort', targetKey: keyAbort, timeoutMs: 2000 })).op, 'opened')
  assert.equal(attemptsByTarget.get(keyAbort), 2)
  assert.equal((await h.openStream(2, { gatewayId: 'gw-busy', targetKey: keyBusy, timeoutMs: 2000 })).op, 'opened')
  assert.equal(attemptsByTarget.get(keyBusy), 2)
  assert.equal((await h.openStream(3, { gatewayId: 'gw-probe', targetKey: keyProbe, timeoutMs: 2000 })).op, 'opened')
  assert.equal(attemptsByTarget.get(keyProbe), 2)

  // Tight deadline fails promptly with HOLEPUNCH_ABORTED rather than burning the full timeout.
  const hLong = makeHarness(makeRetryDht(5000), { hostOptions: { randomPunchIntervalMs: 5000 } })
  const t0 = Date.now()
  const r4 = await hLong.openStream(4, { gatewayId: 'gw-tight', targetKey: keyTight, timeoutMs: 500 })
  const elapsed = Date.now() - t0
  assert.equal(r4.op, 'open_error')
  assert.equal(r4.code, 'HOLEPUNCH_ABORTED')
  assert.ok(elapsed < 400, `should fail promptly without burning full 500ms timeout (took ${elapsed}ms)`)

  await h.host.shutdown()
  await hLong.host.shutdown()
})

test('Mobile resilience: close_gateway batch-removes same-gateway streams without restarting closing gateway retries', async () => {
  const keyA = 'a'.repeat(64)
  const keyB = 'b'.repeat(64)
  const startedTargets = []
  let retryCountA2 = 0
  let udxBFinal = null

  const BatchCloseDHT = makeMockDhtClass({
    init (self) {
      self.randomized = true
      self._randomPunchInterval = 60
      self._randomPunches = 0
      self._randomPunchLimit = 1
      self._lastRandomPunch = 0
    },
    connect (target, opts) {
      const hex = b4a.toString(target, 'hex')
      startedTargets.push(hex)
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      queueMicrotask(() => {
        const allowed = opts.holepunch(2, 3, [], [])
        if (!allowed) {
          udx.emit('error', Object.assign(new Error('HOLEPUNCH_ABORTED'), { code: 'HOLEPUNCH_ABORTED' }))
          return
        }
        if (hex === keyA && startedTargets.length > 1) {
          retryCountA2 += 1
        }
        if (hex === keyB) {
          udxBFinal = udx
        }
      })
      return udx
    }
  })

  const h = makeHarness(BatchCloseDHT, { hostOptions: { randomPunchIntervalMs: 60 } })
  // Stream 1 (gw-a) acquires randomPunchInFlight; stream 2 (gw-a) and stream 3 (gw-b) requeue behind it.
  h.sendToWorklet(encodeControl({
    op: 'open', proto: 1, req_id: 1, stream_id: 1, gateway_id: 'gw-a',
    target_key: keyA, device_seed: '1'.repeat(64), timeout_ms: 5000
  }))
  await new Promise((r) => setTimeout(r, 15))
  h.sendToWorklet(encodeControl({
    op: 'open', proto: 1, req_id: 2, stream_id: 2, gateway_id: 'gw-a',
    target_key: keyA, device_seed: '1'.repeat(64), timeout_ms: 5000
  }))
  const pB = h.openStream(3, { gatewayId: 'gw-b', targetKey: keyB, timeoutMs: 5000 })

  await new Promise((r) => setTimeout(r, 20))
  assert.equal(h.host.stats().activeRandomPunchCount, 1)
  assert.equal(h.host.stats().queuedDialCount, 2)

  // Closing gw-a removes BOTH gw-a streams without restarting stream 2, then wakes gw-b!
  h.sendToWorklet(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: 'gw-a' }))
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(retryCountA2, 0, 'closing gw-a must NOT restart gw-a queued retry')
  assert.equal(h.host.stats().queuedDialCount, 0)
  assert.ok(udxBFinal, 'gw-b must be woken and acquire the random punch slot')

  udxBFinal.emit('open')
  assert.equal((await pB).op, 'opened')
  assert.equal(h.host.stats().activeRandomPunchCount, 0)
  await h.host.shutdown()
})

test('Mobile resilience: suspend fails every unopened stream (active punch, queued retry, in-flight) with SUSPENDED and resume opens cleanly', async () => {
  const keyPunch = 'a'.repeat(64)
  const keyQueued = 'b'.repeat(64)
  const keyInFlight = 'c'.repeat(64)
  const keyAfterResume = 'd'.repeat(64)
  const createdUdx = new Map()
  let destroyedCount = 0

  const SuspendDHT = makeMockDhtClass({
    init (self) {
      self.randomized = true
      self._randomPunchInterval = 60
      self._randomPunches = 0
      self._randomPunchLimit = 1
      self._lastRandomPunch = 0
    },
    connect (target, opts) {
      const hex = b4a.toString(target, 'hex')
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      const origDestroy = udx.destroy.bind(udx)
      udx.destroy = (...args) => {
        destroyedCount += 1
        return origDestroy(...args)
      }
      createdUdx.set(hex, udx)
      if (hex === keyPunch) {
        queueMicrotask(() => { opts.holepunch(2, 3, [], []) })
      } else if (hex === keyQueued) {
        queueMicrotask(() => {
          if (!opts.holepunch(2, 3, [], [])) {
            udx.emit('error', Object.assign(new Error('HOLEPUNCH_ABORTED'), { code: 'HOLEPUNCH_ABORTED' }))
          }
        })
      } else if (hex === keyAfterResume) {
        queueMicrotask(() => udx.emit('open'))
      }
      return udx
    }
  })

  const h = makeHarness(SuspendDHT, { hostOptions: { randomPunchIntervalMs: 60 } })
  const pPunch = h.openStream(1, { gatewayId: 'gw-a', targetKey: keyPunch, timeoutMs: 5000 })
  await new Promise((r) => setTimeout(r, 15))
  const pQueued = h.openStream(2, { gatewayId: 'gw-b', targetKey: keyQueued, timeoutMs: 5000 })
  const pInFlight = h.openStream(3, { gatewayId: 'gw-c', targetKey: keyInFlight, timeoutMs: 5000 })

  await new Promise((r) => setTimeout(r, 20))
  assert.equal(h.host.stats().activeRandomPunchCount, 1)
  assert.equal(h.host.stats().queuedDialCount, 1)
  assert.equal(h.host.stats().streamCount, 3)

  const suspPromise = h.waitControl((m) => m.op === 'suspended' && m.req_id === 99)
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 99 }))

  const [repPunch, repQueued, repInFlight] = await Promise.all([pPunch, pQueued, pInFlight])
  await suspPromise

  assert.equal(repPunch.code, 'SUSPENDED')
  assert.equal(repQueued.code, 'SUSPENDED')
  assert.equal(repInFlight.code, 'SUSPENDED')
  assert.ok(destroyedCount >= 2, 'active and in-flight UDX streams must be destroyed on suspend')
  assert.equal(h.host.stats().activeRandomPunchCount, 0)
  assert.equal(h.host.stats().queuedDialCount, 0)
  assert.equal(h.host.stats().streamCount, 0)

  // Late UDX callbacks from destroyed pre-suspend streams must be ignored cleanly.
  createdUdx.get(keyPunch).emit('open')
  createdUdx.get(keyInFlight).emit('error', new Error('late error after suspend'))

  const resPromise = h.waitControl((m) => m.op === 'resumed' && m.req_id === 100)
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 100 }))
  await resPromise

  const repAfter = await h.openStream(4, { gatewayId: 'gw-d', targetKey: keyAfterResume, timeoutMs: 2000 })
  assert.equal(repAfter.op, 'opened', 'post-resume dial must open immediately')
  assert.equal(h.host.stats().activeRandomPunchCount, 0)
  assert.equal(h.host.stats().queuedDialCount, 0)
  await h.host.shutdown()
})

test('Mobile resilience: degrades cleanly when HyperDHT private fields are absent', async () => {
  const keyA = 'a'.repeat(64)
  let attempts = 0

  const MinimalDHT = makeMockDhtClass({
    connect (target) {
      attempts += 1
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      queueMicrotask(() => {
        if (attempts === 1) {
          udx.emit('error', Object.assign(new Error('HOLEPUNCH_ABORTED'), { code: 'HOLEPUNCH_ABORTED' }))
        } else {
          udx.emit('open')
        }
      })
      return udx
    }
  })

  const h = makeHarness(MinimalDHT, { hostOptions: { randomPunchIntervalMs: 50 } })
  const rep = await h.openStream(1, { gatewayId: 'gw-min', targetKey: keyA, timeoutMs: 2000 })
  assert.equal(rep.op, 'opened')
  assert.equal(attempts, 2)
  assert.equal(h.host.stats().activeRandomPunchCount, 0)
  assert.equal(h.host.stats().queuedDialCount, 0)
  await h.host.shutdown()
})

// ---------------------------------------------------------------------------
// Keepalive anchor (Part A) & P2P diagnostics ring buffer (Part B)
// ---------------------------------------------------------------------------

function makeMockSocket (id) {
  const sock = new EventEmitter()
  sock.id = id
  sock.reusable = false
  return sock
}

function makeMockRawStream (socket, remoteHost = '127.0.0.1', remotePort = 40000) {
  const rs = new EventEmitter()
  rs.socket = socket
  rs.remoteHost = remoteHost
  rs.remotePort = remotePort
  return rs
}

// Helper fake DHT matching real hyperdht@6.37.0 ordering & insert-only SocketRoutes:
// - emits `'open'` synchronously BEFORE `routes.add(target, rawStream)` (`lib/connect.js:520` vs `:524`)
// - stock `routes.add` is INSERT-ONLY (`if (!route)` in `lib/socket-pool.js:85`), so overwriting a
//   stale route only works if worklet-core hooks/evicts properly.
function makeKeepaliveMockDht ({
  onConnect = null,
  onAnchorWrite = null,
  onPeerHandshake = null,
  initialSocket = makeMockSocket('sock-1'),
  dhtSocket = makeMockSocket('dht-main')
} = {}) {
  const routesMap = new Map()
  const connects = []
  const reusableBySocket = new Map()
  let activeSocket = initialSocket
  let activePort = 40001
  let dhtInstance = null
  const FakeDHT = makeMockDhtClass({
    init (dht) {
      dhtInstance = dht
      dht.randomized = false
      dht.firewalled = true
      dht.socket = dhtSocket
      const pool = {
        setReusable (sock, bool) {
          if (sock && sock !== dhtSocket) {
            sock.reusable = bool
            reusableBySocket.set(sock, bool)
          }
        },
        lookup: (sock) => (sock && sock !== dhtSocket ? { socket: sock, get reusable () { return sock.reusable } } : null),
        routes: {
          _routes: routesMap,
          get: (buf) => routesMap.get(b4a.toString(buf, 'hex')) || null,
          // Models stock hyperdht@6.37.0 insert-only SocketRoutes._onconnect.
          add (publicKey, rawStream) {
            const id = b4a.toString(publicKey, 'hex')
            const socket = rawStream.socket
            let route = routesMap.get(id)
            if (!route) {
              const gc = () => {
                if (routesMap.get(id) === route) routesMap.delete(id)
                socket.removeListener('close', gc)
              }
              route = {
                socket,
                address: { host: rawStream.remoteHost, port: rawStream.remotePort },
                gc
              }
              routesMap.set(id, route)
              socket.on('close', gc)
            }
            pool.setReusable(socket, true)
            rawStream.on('error', () => {
              pool.setReusable(socket, false)
              if (!route) route = routesMap.get(id)
              if (route && route.socket === socket) route.gc()
            })
          }
        }
      }
      dht._socketPool = pool
      dht._router = {
        async peerHandshake (target, opts, to) {
          if (onPeerHandshake) return onPeerHandshake(target, opts, to)
          return { noise: b4a.alloc(0), relayed: false, serverAddress: to, clientAddress: to }
        }
      }
    },
    connect (target, opts) {
      const targetHex = b4a.toString(target, 'hex')
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      const rawStream = makeMockRawStream(activeSocket, '127.0.0.1', activePort)
      udx.rawStream = rawStream
      const rec = { targetHex, opts, udx, rawStream, sawRouteAtConnect: routesMap.has(targetHex) }
      connects.push(rec)
      if (onConnect) onConnect(rec)
      if (onAnchorWrite) {
        const origWrite = udx.write
        udx.write = (chunk) => {
          const res = origWrite(chunk)
          if (b4a.toString(chunk, 'ascii').startsWith('GET /_hermes-p2p/v1/keepalive ')) {
            onAnchorWrite(rec, udx)
          }
          return res
        }
      }
      queueMicrotask(() => {
        if (udx.destroyed) return
        // Real hyperdht emits 'open' BEFORE routes.add!
        udx.emit('open')
        if (opts && opts.reusableSocket && dhtInstance) {
          dhtInstance._socketPool.routes.add(target, udx.rawStream)
        }
      })
      return udx
    }
  })
  return {
    FakeDHT,
    routesMap,
    connects,
    dhtSocket,
    reusableBySocket,
    getDht: () => dhtInstance,
    setSocket: (s, port = activePort) => {
      activeSocket = s && typeof s.on === 'function' ? s : Object.assign(makeMockSocket((s && s.id) || 'sock'), s)
      activePort = port
    }
  }
}

test('Keepalive anchor: latches after routes.add, preserves dialing anchor across 8-open burst, is reuse-only, replaces on new socket/routeGen, skips dht.socket, and uses FIN on clean EOF', async () => {
  const keyA = 'a'.repeat(64)
  const keyB = 'b'.repeat(64)
  const keyMain = 'f'.repeat(64)
  const seedA = '1'.repeat(64)
  let autoRespond = false
  let hpRandom = null
  let hpConsistent = null
  const anchorConnects = []
  let keyBConnects = 0
  const mock = makeKeepaliveMockDht({
    onConnect: (rec) => {
      if (rec.targetHex === keyB) {
        keyBConnects += 1
        // keyB connects: 1=stream9, 2=anchor b1, 3=stream10, 4=anchor b2 (verify anchor is reuse-only).
        if (keyBConnects === 4) {
          hpRandom = rec.opts.holepunch(3, 2)
          hpConsistent = rec.opts.holepunch(2, 2)
        }
      }
    },
    onAnchorWrite: (rec, udx) => {
      anchorConnects.push(rec)
      if (autoRespond) {
        queueMicrotask(() => {
          if (!udx.destroyed) udx.emit('data', b4a.from('HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nok\n\r\n', 'ascii'))
        })
      }
    }
  })
  const h = makeHarness(mock.FakeDHT)

  // 1. Burst of 8 concurrent/staggered normal opens on the SAME pooled socket while anchor is still
  //    dialing (no heartbeat yet) must produce EXACTLY 1 anchor connect and zero RSTs (Agy MAJOR / claude m1).
  assert.equal((await h.openStream(1, { gatewayId: '00263722-gw', targetKey: keyA, deviceSeed: seedA, keepalive: true })).op, 'opened')
  await new Promise((r) => setImmediate(r))
  assert.equal(mock.connects.length, 2, 'first open must launch 1 anchor')
  const a1 = mock.connects[1]
  assert.equal(a1.sawRouteAtConnect, true, 'anchor must dial strictly after routes.add')
  assert.equal(a1.opts.reusableSocket, true)
  assert.equal(a1.opts.pool, null)
  assert.equal((await h.getDiagnostics('00263722-gw')).keepalive_state, 'dialing')

  for (let sid = 2; sid <= 8; sid++) {
    assert.equal((await h.openStream(sid, { gatewayId: '00263722-gw', targetKey: keyA, deviceSeed: seedA, keepalive: true })).op, 'opened')
    await new Promise((r) => setImmediate(r))
  }
  assert.equal(a1.udx.destroyed, false, 'dialing anchor on same pooled socket must NOT be torn down by concurrent opens')
  assert.equal(mock.connects.length, 9, 'burst of 8 opens must produce exactly 1 anchor connect (8 normal + 1 anchor)')
  assert.equal(anchorConnects.length, 1, 'server must see exactly 1 keepalive request across burst of 8 opens')
  assert.equal(h.host.stats().activeRandomPunchCount, 0)
  assert.equal(h.host.stats().queuedDialCount, 0)

  // Complete anchor 1's chunked heartbeat -> state becomes open.
  a1.udx.emit('data', b4a.from('HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nok\n\r\n', 'ascii'))
  assert.equal((await h.getDiagnostics('00263722-gw')).keepalive_state, 'open')
  assert.equal(h.host.stats().globalBufferedBytes, 0)
  assert.equal(h.dataFrames.length, 0)

  // 2. Dialing anchor replacement cases:
  //    (a) New socket while dialing MUST overwrite insert-only routesMap and replace the dialing anchor.
  //    (b) Anchor is strictly reuse-only (rejects BOTH random and consistent holepunching), and
  //        same-route normal open does NOT replace it merely because holepunch was probed.
  mock.setSocket(makeMockSocket('sock-b1'), 41001)
  assert.equal((await h.openStream(9, { gatewayId: 'gw-replace', targetKey: keyB, deviceSeed: seedA, keepalive: true })).op, 'opened')
  await new Promise((r) => setImmediate(r))
  const b1 = mock.connects[mock.connects.length - 1]
  assert.equal(b1.udx.destroyed, false)

  const sockB2 = makeMockSocket('sock-b2')
  mock.setSocket(sockB2, 41002)
  assert.equal((await h.openStream(10, { gatewayId: 'gw-replace', targetKey: keyB, deviceSeed: seedA, keepalive: true })).op, 'opened')
  await new Promise((r) => setImmediate(r))
  assert.equal(b1.udx.destroyed, true, 'dialing anchor on old socket must be torn down on new-socket normal open')
  assert.equal(mock.routesMap.get(keyB).socket, sockB2, 'fresh open must overwrite stale route in insert-only map before anchor launches')
  const b2 = mock.connects[mock.connects.length - 1]
  assert.equal(b2.udx.rawStream.socket.id, 'sock-b2')
  assert.equal(hpRandom, false, 'anchor must NEVER start a random punch')
  assert.equal(hpConsistent, false, 'anchor is reuse-only and must NEVER start a consistent fallback punch')

  autoRespond = true
  // Same route/socket open must NOT aggressively tear down b2 (no !holepunchCalled heuristic!).
  b2.udx.emit('data', b4a.from('HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nok\n\r\n', 'ascii'))
  assert.equal((await h.openStream(11, { gatewayId: 'gw-replace', targetKey: keyB, deviceSeed: seedA, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(b2.udx.destroyed, false, 'same routeGen/socket open must NOT replace anchor')
  assert.equal((await h.getDiagnostics('gw-replace')).keepalive_state, 'open')

  // 3. Same-socket open does NOT duplicate open anchor; Wi-Fi->5G handoff DOES replace it gracefully.
  const connectsBeforeSame = mock.connects.length
  assert.equal((await h.openStream(12, { gatewayId: 'gw-replace', targetKey: keyB, deviceSeed: seedA, keepalive: true })).op, 'opened')
  await new Promise((r) => setImmediate(r))
  assert.equal(mock.connects.length, connectsBeforeSame + 1, 'no duplicate anchor on same socket')

  mock.setSocket(makeMockSocket('sock-5g'), 41003)
  assert.equal((await h.openStream(13, { gatewayId: 'gw-replace', targetKey: keyB, deviceSeed: seedA, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(b2.udx.ended, true, 'stale-socket open anchor should close gracefully')
  const a5g = mock.connects[mock.connects.length - 1]
  assert.equal(a5g.udx.rawStream.socket.id, 'sock-5g', 'new anchor must ride new 5G socket')

  // 4. Clean peer EOF uses FIN (udx.end) and reconnects immediately while route is still cached.
  a5g.udx.emit('end')
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(a5g.udx.ended, true, 'clean EOF must send FIN, not RST')
  assert.equal(a5g.udx.destroyed, false, 'clean EOF must not destroy immediately')
  const aReconnect = mock.connects[mock.connects.length - 1]
  assert.notEqual(aReconnect, a5g, 'drop with cached route must reconnect immediately')
  assert.equal((await h.getDiagnostics('gw-replace')).keepalive_state, 'open')

  // 5. Drop after route eviction goes idle and zeroizes keyPair (no backoff/punches).
  mock.routesMap.delete(keyB)
  aReconnect.udx.emit('error', Object.assign(new Error('reset'), { code: 'ECONNRESET' }))
  assert.ok(aReconnect.opts.keyPair.secretKey.every((b) => b === 0), 'idle drop must zeroize anchor secretKey')
  assert.equal((await h.getDiagnostics('gw-replace')).keepalive_state, 'idle')

  // 6. Claude m2: cached route on `dht.socket` skips anchor creation and zeroizes keyPair;
  //    switching an anchored gateway onto `dht.socket` closes its obsolete anchor without restarting.
  mock.setSocket(mock.dhtSocket)
  const connectsBeforeMain = mock.connects.length
  assert.equal((await h.openStream(14, { gatewayId: 'gw-main-sock', targetKey: keyMain, deviceSeed: seedA, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(mock.connects.length, connectsBeforeMain + 1, 'dht.socket route must NOT launch an anchor')
  assert.ok(mock.connects[mock.connects.length - 1].opts.keyPair.secretKey.every((b) => b === 0), 'dht.socket skip must zeroize keyPair')
  assert.equal((await h.getDiagnostics('gw-main-sock')).keepalive_state, 'idle')

  assert.equal((await h.openStream(15, { gatewayId: '00263722-gw', targetKey: keyA, deviceSeed: seedA, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(a1.udx.ended, true, 'switching from pooled socket to dht.socket must close obsolete anchor')
  assert.equal(h.host.stats().anchorCount, 0)

  await h.host.shutdown()
})

test('Keepalive anchor: 403/empty-200 unsupported (cleared on close_gateway), partial chunk times out, 503/pre-header transient, suspend/close/shutdown zeroize without resume dial', async () => {
  const key403 = 'c'.repeat(64)
  const key503 = 'd'.repeat(64)
  const keyLife = 'e'.repeat(64)
  const keyPartial = '9'.repeat(64)
  let s503Attempts = 0
  let preHeaderDone = false
  let srv403Upgraded = false
  const anchorWrites = new Map()
  const anchorKps = new Map()

  const mock = makeKeepaliveMockDht({
    onAnchorWrite: (rec, udx) => {
      anchorWrites.set(rec.targetHex, (anchorWrites.get(rec.targetHex) || 0) + 1)
      anchorKps.set(rec.targetHex, rec.opts.keyPair)
      queueMicrotask(() => {
        if (udx.destroyed) return
        if (rec.targetHex === key403) {
          if (srv403Upgraded) udx.emit('data', b4a.from('HTTP/1.1 200 OK\r\n\r\nok\n', 'ascii'))
          else udx.emit('data', b4a.from('HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n', 'ascii'))
        } else if (rec.targetHex === keyPartial) {
          // Headers + chunk-size framing only, NO chunk payload (Codex minor #2).
          udx.emit('data', b4a.from('HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n', 'ascii'))
        } else if (rec.targetHex === key503) {
          s503Attempts += 1
          if (s503Attempts === 1) udx.emit('data', b4a.from('HTTP/1.1 503 Unavailable\r\n\r\n', 'ascii'))
          else if (!preHeaderDone) { preHeaderDone = true; udx.emit('end'); udx.emit('close') }
          else udx.emit('data', b4a.from('HTTP/1.1 200 OK\r\n\r\nok\n', 'ascii'))
        } else {
          udx.emit('data', b4a.from('HTTP/1.1 200 OK\r\n\r\nok\n', 'ascii'))
        }
      })
    }
  })

  const h = makeHarness(mock.FakeDHT, { hostOptions: { keepaliveOpenTimeoutMs: 60 } })
  // 403 marks unsupported once, zeroizes keyPair, and never retries on later opens until close_gateway.
  assert.equal((await h.openStream(1, { gatewayId: 'gw-403', targetKey: key403, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  assert.equal((await h.getDiagnostics('gw-403')).keepalive_state, 'unsupported')
  assert.ok(anchorKps.get(key403).secretKey.every((b) => b === 0))
  assert.equal((await h.openStream(2, { gatewayId: 'gw-403', targetKey: key403, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(anchorWrites.get(key403), 1)

  // Agy minor #2: close_gateway clears unsupportedKeepalive so an upgraded server works on reconnect.
  h.sendToWorklet(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: 'gw-403' }))
  assert.equal(h.host.stats().unsupportedKeepaliveCount, 0)
  assert.equal((await h.getDiagnostics('gw-403')).keepalive_state, 'idle')
  srv403Upgraded = true
  assert.equal((await h.openStream(20, { gatewayId: 'gw-403', targetKey: key403, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  assert.equal(anchorWrites.get(key403), 2)
  assert.equal((await h.getDiagnostics('gw-403')).keepalive_state, 'open')

  // Codex minor #2: chunk-size framing without payload must NOT confirm heartbeat; openTimer times it out.
  assert.equal((await h.openStream(21, { gatewayId: '00263723-partial', targetKey: keyPartial, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 20))
  assert.equal((await h.getDiagnostics('00263723-partial')).keepalive_state, 'dialing', 'partial chunk must stay dialing')
  await new Promise((r) => setTimeout(r, 90))
  const partialDiag = await h.getDiagnostics('00263723-partial')
  assert.equal(partialDiag.keepalive_state, 'idle', 'stalled partial chunk must time out')
  assert.ok(partialDiag.events.some((e) => e.event === 'keepalive_close' && e.error_code === 'TIMEOUT'))

  // 503 and pre-header EOF do NOT mark unsupported; next normal open succeeds.
  assert.equal((await h.openStream(3, { gatewayId: 'gw-503', targetKey: key503, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  assert.equal((await h.getDiagnostics('gw-503')).keepalive_state, 'idle')
  assert.equal((await h.openStream(4, { gatewayId: 'gw-503', targetKey: key503, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  assert.equal((await h.getDiagnostics('gw-503')).keepalive_state, 'idle')
  assert.equal((await h.openStream(5, { gatewayId: 'gw-503', targetKey: key503, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  assert.equal((await h.getDiagnostics('gw-503')).keepalive_state, 'open')

  // Suspend zeroizes keyPairs and resume does NOT proactively dial anchors (lazy re-anchor on next open).
  assert.equal((await h.openStream(6, { gatewayId: 'gw-life', targetKey: keyLife, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  const preSuspendKp = anchorKps.get(keyLife)
  const suspAck = h.waitControl((m) => m.op === 'suspended' && m.req_id === 501)
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 501 }))
  await suspAck
  assert.equal(h.host.stats().anchorCount, 0)
  assert.ok(preSuspendKp.secretKey.every((b) => b === 0), 'suspend must zeroize anchor keyPair')
  assert.equal((await h.getDiagnostics('gw-life')).keepalive_state, 'suspended')

  const writesBeforeResume = anchorWrites.get(keyLife)
  const resAck = h.waitControl((m) => m.op === 'resumed' && m.req_id === 502)
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 502 }))
  await resAck
  await new Promise((r) => setTimeout(r, 40))
  assert.equal(anchorWrites.get(keyLife), writesBeforeResume, 'resume must NOT proactively dial anchors')

  // Next normal open after resume re-anchors; close_gateway tears it down and zeroizes keyPair.
  assert.equal((await h.openStream(7, { gatewayId: 'gw-life', targetKey: keyLife, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  assert.equal(anchorWrites.get(keyLife), writesBeforeResume + 1)
  const postResumeKp = anchorKps.get(keyLife)
  h.sendToWorklet(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: 'gw-life' }))
  assert.equal(h.host.stats().anchorCount, 0)
  assert.ok(postResumeKp.secretKey.every((b) => b === 0), 'close_gateway must zeroize anchor keyPair')
  await h.host.shutdown()
})

test('P2P diagnostics: 100-event ISO ring coalesces reused dial_ok, isolates NAT per gateway across pools, returns [] for punctuation-only gateway_id, skips probes, caps reply size, and leaks no secrets', async () => {
  const secretSeed = 'deadbeef'.repeat(8)
  const targetKey = 'cafebabe'.repeat(8)
  const targetKeyPoolA = '12345678'.repeat(8)
  let failNext = true
  const sock = { id: 'pooled-1' }
  const sockA = { id: 'pooled-a' }
  const routesMap = new Map()
  const FakeDHT = makeMockDhtClass({
    init (dht, opts) {
      const host = opts && opts.bootstrap && opts.bootstrap[0] && opts.bootstrap[0].host
      // Pool A (198.51.100.1) is open/consistent; Pool B (198.51.100.42) is randomized/firewalled.
      const isPoolA = host === '198.51.100.1'
      dht.randomized = !isPoolA
      dht.firewalled = !isPoolA
      dht._socketPool = {
        routes: { get: (b) => routesMap.get(b4a.toString(b, 'hex')) || null },
        lookup: (s) => (s ? { socket: s } : null)
      }
    },
    connect (target) {
      const targetHex = b4a.toString(target, 'hex')
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      udx.rawStream = { socket: targetHex === targetKeyPoolA ? sockA : sock }
      queueMicrotask(() => {
        if (udx.destroyed) return
        if (targetHex === targetKeyPoolA) {
          udx.emit('open')
          routesMap.set(targetHex, { socket: sockA })
        } else if (failNext) {
          udx.emit('error', Object.assign(new Error(`err ${targetKey} 198.51.100.42:49737 ${secretSeed}`), { code: 'PEER_NOT_FOUND' }))
        } else {
          udx.emit('open')
          routesMap.set(targetHex, { socket: sock })
        }
      })
      return udx
    }
  })

  let tick = 1_765_121_600_000
  const h = makeHarness(FakeDHT, { hostOptions: { now: () => { tick += 10; return tick } } })

  // Create Pool A first (randomized=false, firewalled=false) so it is the first entry in dhtPool.
  assert.equal((await h.openStream(1, { gatewayId: 'aaaaaaaa-poolA', targetKey: targetKeyPoolA, deviceSeed: secretSeed, bootstrap: ['198.51.100.1:49737'], keepalive: false, timeoutMs: 1000 })).op, 'opened')

  // Pool B gateway fails dial (no anchor, no active stream): diagnostics MUST report Pool B's NAT (randomized=true), NOT Pool A's!
  assert.equal((await h.openStream(2, { gatewayId: 'bbbbbbbb-poolB', targetKey, deviceSeed: secretSeed, bootstrap: ['198.51.100.42:49737'], timeoutMs: 1000 })).op, 'open_error')
  const diagPoolB = await h.getDiagnostics('bbbbbbbb-poolB')
  assert.deepEqual(diagPoolB.dht, { randomized: true, firewalled: true }, 'failed gateway must report its own NAT, not another pool')

  // Unknown gateway and punctuation-only gateway_id must return [] and unknown NAT (never another gateway's events/NAT).
  for (const badId of ['cccccccc-never', '...', '!!!', '   ']) {
    const d = await h.getDiagnostics(badId)
    assert.deepEqual(d.events, [], `gateway_id ${JSON.stringify(badId)} must return empty events`)
    assert.deepEqual(d.dht, { randomized: null, firewalled: null }, `gateway_id ${JSON.stringify(badId)} must report unknown NAT`)
  }

  // 110 errors -> global ring caps at 100.
  for (let i = 3; i <= 112; i++) {
    await h.openStream(i, { gatewayId: '00263722-gw', targetKey, deviceSeed: secretSeed, bootstrap: ['198.51.100.42:49737'], timeoutMs: 1000 })
  }
  // Probes are excluded from diagnostics.
  await h.openStream(113, { gatewayId: 'p2p-probe-999', targetKey, deviceSeed: secretSeed, timeoutMs: 1000 })

  // 5 consecutive reused-route dial_ok coalesce into 1 entry so error context is preserved.
  failNext = false
  routesMap.set(targetKey, { socket: sock })
  for (let i = 114; i <= 118; i++) {
    assert.equal((await h.openStream(i, { gatewayId: '00263722-gw', targetKey, deviceSeed: secretSeed, bootstrap: ['198.51.100.42:49737'], keepalive: false })).op, 'opened')
  }

  const diag = await h.getDiagnostics('00263722-gw')
  assert.equal(diag.events.length, 100, 'ring must cap at 100 events')
  assert.equal('gateway_id' in diag, false, 'reply must omit echoed gateway_id')
  assert.deepEqual(diag.dht, { randomized: true, firewalled: true })
  assert.match(diag.events[0].ts, /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/)
  const last = diag.events[diag.events.length - 1]
  assert.equal(last.event, 'dial_ok')
  assert.equal(last.reused_route, true)
  assert.equal(last.count, 5, 'consecutive reused dial_ok must coalesce')
  assert.equal(diag.events.some((e) => e.gateway_prefix.startsWith('p2p')), false, 'probes must be skipped')

  const serialized = JSON.stringify(diag)
  assert.ok(!serialized.includes(secretSeed) && !serialized.includes(targetKey) && !serialized.includes('198.51.100.42') && !/[0-9a-fA-F]{64}/.test(serialized))

  // Oversized incoming get_diagnostics frame (65 KiB gateway_id) must NOT crash the worklet!
  const hugeId = 'x'.repeat(65000)
  const hugeReply = h.waitControl((m) => m.op === 'diagnostics' && m.req_id === 8888, 1000)
  h.sendToWorklet(encodeControl({ op: 'get_diagnostics', proto: 1, req_id: 8888, gateway_id: hugeId }))
  const gotHuge = await hugeReply
  assert.equal(gotHuge.req_id, 8888)
  assert.equal('gateway_id' in gotHuge, false)

  await h.host.shutdown()
})

// Shared route-aware mock DHT mirroring hyperdht@6.37.0 `_socketPool.routes._routes`,
// `_router.peerHandshake` -> `dht.request`, and `dht.session()` (used across Fixes 1-5).
function makeRouteMockDht (cfg = {}) {
  const routesMap = new Map()
  const requestOptsSeen = []
  const handshakeSockets = []
  const rawStreams = []
  const anchorUdxs = []
  let dhtInst = null
  let freshPunches = 0

  const MockRouteDHT = makeMockDhtClass({
    init (dht) {
      dhtInst = dht
      dht.randomized = cfg.randomized ?? false
      dht.firewalled = cfg.firewalled ?? true
      dht.socket = makeMockSocket('dht-main')
      dht.session = () => ({ _destroyed: false, destroy () { this._destroyed = true } })
      dht.request = async (msg, to, opts) => {
        requestOptsSeen.push(opts || {})
        if (cfg.onRequest) return cfg.onRequest(msg, to, opts)
        return { value: b4a.alloc(0), from: to, to }
      }
      dht._socketPool = {
        setReusable (s, b) { s.reusable = b },
        lookup: (s) => (s && s !== dht.socket ? { socket: s } : null),
        routes: {
          _routes: routesMap,
          get: (buf) => routesMap.get(b4a.toString(buf, 'hex')) || null,
          // Strictly insert-only like hyperdht@6.37.0 lib/socket-pool.js:85.
          add (pk, rs) {
            const id = b4a.toString(pk, 'hex')
            if (!routesMap.has(id)) {
              const gc = () => { if (routesMap.get(id)?.socket === rs.socket) routesMap.delete(id) }
              routesMap.set(id, { socket: rs.socket, address: { host: rs.remoteHost, port: rs.remotePort }, gc })
            }
          }
        }
      }
      dht._router = {
        async peerHandshake (target, opts, to) {
          handshakeSockets.push(opts && opts.socket)
          const res = await dht.request({ command: 1, target }, to, { socket: opts?.socket, session: opts?.session })
          return { noise: res.value || b4a.alloc(0), relayed: false, serverAddress: to, clientAddress: to }
        }
      }
    },
    connect (target, opts) {
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      const session = dhtInst.session()
      udx.once('close', () => session.destroy())
      const origWrite = udx.write
      udx.write = (chunk) => {
        const res = origWrite(chunk)
        if (b4a.toString(chunk, 'ascii').startsWith('GET /_hermes-p2p/v1/keepalive ')) {
          anchorUdxs.push(udx)
          if (!cfg.blockAnchorResponse?.()) {
            queueMicrotask(() => {
              if (!udx.destroyed) udx.emit('data', b4a.from('HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nok\n\r\n', 'ascii'))
            })
          }
        }
        return res
      }
      ;(async () => {
        await Promise.resolve()
        if (udx.destroyed) return
        const cached = opts.reusableSocket ? dhtInst._socketPool.routes.get(target) : null
        let usedSocket = null
        if (cached) {
          try {
            await dhtInst._router.peerHandshake(target, { socket: cached.socket, session }, cached.address)
            if (udx.destroyed) return
            usedSocket = cached.socket
          } catch {}
        }
        if (udx.destroyed) return
        if (!usedSocket) {
          if (cfg.beforeHolepunch) await cfg.beforeHolepunch(udx, target)
          if (udx.destroyed) return
          const fastOpen = cfg.fastOpen?.(target)
          if (!fastOpen) {
            const allowed = opts.holepunch ? opts.holepunch(2, 2, [], []) : true
            if (!allowed) {
              udx.emit('error', Object.assign(new Error('Client aborted holepunch'), { code: 'HOLEPUNCH_ABORTED' }))
              return
            }
          }
          freshPunches += 1
          if (cfg.onFreshPunch) await cfg.onFreshPunch(freshPunches, udx, target)
          if (udx.destroyed) return
          usedSocket = cfg.getSocket ? cfg.getSocket(target, freshPunches) : makeMockSocket(`sock-${freshPunches}`)
        }
        const rs = makeMockRawStream(usedSocket, '127.0.0.1', 42000 + freshPunches)
        udx.rawStream = rs
        rawStreams.push(rs)
        udx.emit('open')
        if (opts.reusableSocket && cfg.serverReusable !== false) dhtInst._socketPool.routes.add(target, rs)
      })()
      return udx
    }
  })

  return {
    DHT: MockRouteDHT,
    routesMap,
    requestOptsSeen,
    handshakeSockets,
    rawStreams,
    anchorUdxs,
    get dht () { return dhtInst },
    get freshPunches () { return freshPunches }
  }
}

test('Fix 1 (insert-only route map, bounded probe, target+socket match): evicts exact routeGen, sets retry:false, overwrites stale route, ignores late error & wrong-target handshake', async () => {
  const targetKey = 'a'.repeat(64)
  const otherTarget = 'e'.repeat(64)
  const seed = '1'.repeat(64)
  const sock1 = makeMockSocket('sock-gen1')
  const sock2 = makeMockSocket('sock-gen2')
  let reuseShouldFail = false
  const mock = makeRouteMockDht({
    getSocket: () => (reuseShouldFail ? sock2 : sock1),
    async onRequest (_msg, to, opts) {
      if (reuseShouldFail && opts?.socket === sock1) {
        throw Object.assign(new Error('Request timed out'), { code: 'REQUEST_TIMEOUT' })
      }
      return { value: b4a.alloc(0), from: to, to }
    }
  })
  const h = makeHarness(mock.DHT)

  assert.equal((await h.openStream(1, { gatewayId: 'f7cabb28-gw', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 30))
  assert.equal(mock.routesMap.get(targetKey).socket, sock1)
  assert.equal(mock.anchorUdxs.length, 1)
  assert.equal(mock.anchorUdxs[0].rawStream.socket, sock1)
  assert.equal(mock.requestOptsSeen.some((o) => o.retry === false), true, 'route reuse probe must pass retry:false')
  const oldStreamRaw = mock.rawStreams[0]

  // m2: failed handshake on dht.socket OR for another target using sock1 must NOT evict targetKey's route!
  await assert.rejects(() => mock.dht._router.peerHandshake(b4a.from(otherTarget, 'hex'), { socket: sock1 }, { host: '127.0.0.1', port: 1 })
    .then(() => { throw new Error('expected') }).catch(() => { throw Object.assign(new Error('timeout'), { code: 'REQUEST_TIMEOUT' }) }))
  reuseShouldFail = true
  await assert.rejects(() => mock.dht._router.peerHandshake(b4a.from(otherTarget, 'hex'), { socket: sock1 }, { host: '127.0.0.1', port: 1 }))
  assert.equal(mock.routesMap.get(targetKey)?.socket, sock1, 'mismatched-target handshake must NOT evict targetKey route')

  // Real reuse failure on targetKey -> evicts sock1, publishes sock2 overwriting insert-only map before anchor starts.
  assert.equal((await h.openStream(2, { gatewayId: 'f7cabb28-gw', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 30))
  assert.equal(mock.routesMap.get(targetKey).socket, sock2)
  assert.equal(sock2.reusable, true)
  assert.equal(sock1.reusable, false)
  assert.equal(mock.anchorUdxs[mock.anchorUdxs.length - 1].rawStream.socket, sock2)

  // Late old-stream error on sock1 MUST NOT evict sock2 or clear sock2.reusable.
  oldStreamRaw.emit('error', new Error('late stream reset'))
  assert.equal(mock.routesMap.get(targetKey).socket, sock2)
  assert.equal(sock2.reusable, true)

  // Subsequent open reuses sock2 directly.
  const probesBefore = mock.handshakeSockets.length
  assert.equal((await h.openStream(3, { gatewayId: 'f7cabb28-gw', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(mock.handshakeSockets.length, probesBefore + 1)

  const diag = await h.getFullDiagnostics()
  assert.ok(diag.events.some((e) => e.event === 'route_reuse_fail' && e.error_code === 'REQUEST_TIMEOUT' && e.sid === 2))
  assert.ok(diag.events.some((e) => e.event === 'route_evict' && e.reason === 'reuse_fail'))
  assert.ok(diag.events.some((e) => e.event === 'route_publish' && e.route_gen >= 2))
  await h.host.shutdown()
})

test('Fix 2 (single-flight at reuse-failure boundary + rc.3 non-serialization): staggered stale probes punch ONCE, superseded probe restarts on new route, rc.3 parallel dials never serialize', async () => {
  const targetKey = 'b'.repeat(64)
  const seed = '2'.repeat(64)
  const sock1 = makeMockSocket('sf-sock-1')
  const sock2 = makeMockSocket('sf-sock-2')
  let activeSock = sock1
  let staleSock1 = false
  let probeSeq = 0
  let releaseSecondProbe = null
  let releaseRecoveryPunch = null
  let blockAnchor = false

  const mock = makeRouteMockDht({
    getSocket: () => activeSock,
    blockAnchorResponse: () => blockAnchor,
    async onRequest (_msg, to, opts) {
      if (staleSock1 && opts?.socket === sock1) {
        const mySeq = ++probeSeq
        if (mySeq === 1) {
          await new Promise((r) => setTimeout(r, 10))
          throw Object.assign(new Error('timeout-1'), { code: 'REQUEST_TIMEOUT' })
        }
        // Staggered second stale probe finishes AFTER R1 already published sock2!
        await new Promise((r) => { releaseSecondProbe = r })
        throw Object.assign(new Error('timeout-2'), { code: 'REQUEST_TIMEOUT' })
      }
      return { value: b4a.alloc(0), from: to, to }
    },
    async onFreshPunch (n) {
      if (n === 2) await new Promise((r) => { releaseRecoveryPunch = r })
    }
  })
  const h = makeHarness(mock.DHT)

  // 1. Warm up routeGen 1 + anchor on sock1.
  assert.equal((await h.openStream(1, { gatewayId: 'f7cabb28-sf', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  assert.equal((await h.getDiagnostics('f7cabb28-sf')).keepalive_state, 'open')
  assert.equal(mock.freshPunches, 1)

  // 2. Staggered stale probes (R1 + R2) plus R3 arriving mid-recovery; block anchor HTTP response
  //    to prove followers open immediately on route publication without waiting for anchor HTTP.
  staleSock1 = true
  activeSock = sock2
  blockAnchor = true
  const p1 = h.openStream(2, { gatewayId: 'f7cabb28-sf', targetKey, deviceSeed: seed, keepalive: true })
  const p2 = h.openStream(3, { gatewayId: 'f7cabb28-sf', targetKey, deviceSeed: seed, keepalive: true })
  await new Promise((r) => setTimeout(r, 30))
  const p3 = h.openStream(4, { gatewayId: 'f7cabb28-sf', targetKey, deviceSeed: seed, keepalive: true })
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(mock.freshPunches, 2, 'staggered stale probes + mid-recovery dial must run ONLY ONE recovery punch')
  assert.ok(releaseRecoveryPunch)
  releaseRecoveryPunch()
  if (releaseSecondProbe) releaseSecondProbe()

  const [r1, r2, r3] = await Promise.all([p1, p2, p3])
  assert.equal(r1.op, 'opened')
  assert.equal(r2.op, 'opened')
  assert.equal(r3.op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  assert.equal(mock.freshPunches, 2, 'superseded probe must reuse sock2 instead of punching a 3rd time')
  assert.equal(mock.routesMap.get(targetKey).socket, sock2)
  const diag = await h.getFullDiagnostics()
  assert.equal(diag.events.filter((e) => e.event === 'keepalive_close' && e.error_code === 'REPLACED').length, 0)
  await h.host.shutdown()

  // 3. rc.3 server (no reusableSocket -> never publishes a route): cold burst shares 1 initial dial,
  //    then once it ends without a route all waiters dial concurrently and subsequent bursts never serialize!
  let concurrentPunches = 0
  let maxConcurrent = 0
  const releaseAll = []
  const rc3 = makeRouteMockDht({
    serverReusable: false,
    async onFreshPunch () {
      concurrentPunches += 1
      maxConcurrent = Math.max(maxConcurrent, concurrentPunches)
      await new Promise((r) => releaseAll.push(r))
      concurrentPunches -= 1
    }
  })
  const hRc3 = makeHarness(rc3.DHT)
  const rc3Cold = [1, 2, 3].map((sid) =>
    hRc3.openStream(sid, { gatewayId: 'f7cabb28-rc3', targetKey, deviceSeed: seed, keepalive: false })
  )
  await new Promise((r) => setTimeout(r, 25))
  assert.equal(rc3.freshPunches, 1, 'cold burst shares 1 initial fresh dial before server capability is known')
  assert.equal(hRc3.host.stats().singleFlightFollowerCount, 2)
  releaseAll.shift()()
  await new Promise((r) => setTimeout(r, 25))
  assert.equal(concurrentPunches, 2, 'rc.3 waiters must fan out concurrently once initial dial opens without a route')
  assert.equal(hRc3.host.stats().singleFlightFollowerCount, 0)
  while (releaseAll.length > 0) releaseAll.shift()()
  assert.ok((await Promise.all(rc3Cold)).every((r) => r.op === 'opened'))

  maxConcurrent = 0
  const rc3Promises = [4, 5, 6].map((sid) =>
    hRc3.openStream(sid, { gatewayId: 'f7cabb28-rc3', targetKey, deviceSeed: seed, keepalive: false })
  )
  await new Promise((r) => setTimeout(r, 30))
  assert.equal(maxConcurrent, 3, 'rc.3 servers without reusableSocket must NOT serialize parallel consistent dials')
  assert.equal(hRc3.host.stats().singleFlightFollowerCount, 0)
  while (releaseAll.length > 0) releaseAll.shift()()
  const rc3Res = await Promise.all(rc3Promises)
  assert.ok(rc3Res.every((r) => r.op === 'opened'))
  await hRc3.host.shutdown()
})

test('Fix 4 (watchdog, freeze grace m3, adaptive interval m4, stale hint): continuous liveness, freeze tolerance, slow-server scaling, and active-resume/liveness stale eviction', async () => {
  const targetKey = 'c'.repeat(64)
  const seed = '3'.repeat(64)
  const sock1 = makeMockSocket('ka-sock-1')
  const sock2 = makeMockSocket('ka-sock-2')
  const sock3 = makeMockSocket('ka-sock-3')
  let activeSock = sock1

  const mock = makeRouteMockDht({ getSocket: () => activeSock })
  const h = makeHarness(mock.DHT, { hostOptions: { keepaliveHeartbeatTimeoutMs: 90 } })

  // 1. Continuous heartbeats reset watchdog; missing heartbeats trip watchdog & evict route.
  assert.equal((await h.openStream(1, { gatewayId: 'f7cabb28-wd', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  assert.equal((await h.getDiagnostics('f7cabb28-wd')).keepalive_state, 'open')
  const anchor1 = mock.anchorUdxs[0]
  for (let i = 0; i < 3; i++) {
    await new Promise((r) => setTimeout(r, 40))
    anchor1.emit('data', b4a.from('3\r\nok\n\r\n', 'ascii'))
  }
  assert.equal(anchor1.destroyed, false)
  await new Promise((r) => setTimeout(r, 130))
  assert.equal(anchor1.destroyed, true, 'watchdog must destroy stale anchor')
  assert.equal(mock.routesMap.has(targetKey), false, 'stale anchor must evict its route')

  // 2. Next dial skips reuse on evicted sock1 and establishes sock2.
  activeSock = sock2
  mock.handshakeSockets.length = 0
  assert.equal((await h.openStream(2, { gatewayId: 'f7cabb28-wd', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  assert.equal(mock.handshakeSockets.includes(sock1), false)
  assert.deepEqual(mock.handshakeSockets, [sock2])

  // 3. Stale hint (claude MAJOR-1, agy #2): plain active `resume` (no reason, e.g. grace-window foreground)
  //    MUST preserve healthy route & open anchor, whereas `resume` with `reason: 'network_changed'` and
  //    `invalidate_routes` MUST evict!
  const anchor2 = mock.anchorUdxs[mock.anchorUdxs.length - 1]
  const plainResAck = h.waitControl((m) => m.op === 'resumed' && m.req_id === 500)
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 500 }))
  await plainResAck
  const punchesBeforePlainResume = mock.freshPunches
  mock.handshakeSockets.length = 0
  assert.equal((await h.openStream(30, { gatewayId: 'f7cabb28-wd', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  assert.equal(anchor2.destroyed, false, 'plain active resume must NOT destroy healthy open anchor')
  assert.equal(mock.freshPunches, punchesBeforePlainResume, 'plain active resume must reuse route with 0 punches')
  assert.equal(mock.handshakeSockets.includes(sock2), true, 'plain active resume must reuse cached sock2')

  const resAck = h.waitControl((m) => m.op === 'resumed' && m.req_id === 501)
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 501, reason: 'network_changed' }))
  await resAck
  activeSock = sock3
  mock.handshakeSockets.length = 0
  assert.equal((await h.openStream(3, { gatewayId: 'f7cabb28-wd', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  assert.equal(mock.handshakeSockets.includes(sock2), false, 'network_changed resume must skip reuse on stale sock2')
  assert.equal(mock.routesMap.get(targetKey).socket, sock3)

  // Also test explicit `invalidate_routes` (failed liveness check).
  h.sendToWorklet(encodeControl({ op: 'invalidate_routes', proto: 1, gateway_id: 'f7cabb28-wd', reason: 'liveness_failed' }))
  activeSock = sock1
  mock.handshakeSockets.length = 0
  assert.equal((await h.openStream(4, { gatewayId: 'f7cabb28-wd', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 25))
  assert.equal(mock.handshakeSockets.includes(sock3), false, 'invalidate_routes must skip reuse on stale sock3')

  const diag = await h.getFullDiagnostics()
  assert.ok(diag.events.some((e) => e.event === 'keepalive_watchdog' && e.error_code === 'HEARTBEAT_TIMEOUT'))
  assert.ok(diag.events.some((e) => e.event === 'route_evict' && e.reason === 'network_changed'))
  assert.ok(diag.events.some((e) => e.event === 'route_evict' && e.reason === 'liveness_failed'))
  await h.host.shutdown()

  // 4. Freeze grace (codex #1, agy #5) + initial learning window for slow servers (codex #5):
  //    (a) Slow server whose first interval (95 ms) exceeds base timeout (60 ms) survives inside the
  //        initial learning window and learns the slower interval on heartbeat #2.
  let fakeNow = 1_765_122_000_000
  const mockSlow = makeRouteMockDht({ getSocket: () => makeMockSocket('slow-sock') })
  const hSlow = makeHarness(mockSlow.DHT, {
    hostOptions: { now: () => fakeNow, keepaliveHeartbeatTimeoutMs: 60 }
  })
  assert.equal((await hSlow.openStream(1, { gatewayId: 'f7cabb28-slw', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 20))
  const slowAnchor = mockSlow.anchorUdxs[0]
  await new Promise((r) => setTimeout(r, 75))
  assert.equal(slowAnchor.destroyed, false, 'slow server must survive past base 60 ms timeout inside initial learning window (codex #5)')
  fakeNow += 95
  slowAnchor.emit('data', b4a.from('3\r\nok\n\r\n', 'ascii'))
  await new Promise((r) => setTimeout(r, 110))
  assert.equal(slowAnchor.destroyed, false, 'learned timeout must tolerate subsequent 95 ms slow intervals')
  await hSlow.host.shutdown()

  //    (b) OS freeze (> 5 s overdue) followed IMMEDIATELY by a new openStream (lazy check inside
  //        handleOpen/startConnectAttempt) MUST keep freeze grace alive until grace expires, NOT
  //        cancel grace on the second check (codex #1), and a buffered heartbeat draining during
  //        freeze grace must NOT inflate observedIntervalMs (agy #5)!
  fakeNow = 1_765_122_100_000
  const mockFreeze = makeRouteMockDht({ getSocket: () => makeMockSocket('freeze-sock') })
  const hFreeze = makeHarness(mockFreeze.DHT, {
    hostOptions: { now: () => fakeNow, keepaliveHeartbeatTimeoutMs: 60 }
  })
  assert.equal((await hFreeze.openStream(1, { gatewayId: 'f7cabb28-frz', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
  await new Promise((r) => setTimeout(r, 20))
  const fAnchor = mockFreeze.anchorUdxs[0]
  // Establish baseline 20 ms interval via heartbeat #2.
  fakeNow += 20
  fAnchor.emit('data', b4a.from('3\r\nok\n\r\n', 'ascii'))
  // Simulate 10 s OS freeze (> 5 s overdue) and IMMEDIATELY open a stream before buffered heartbeat drains!
  fakeNow += 10_000
  assert.equal((await hFreeze.openStream(2, { gatewayId: 'f7cabb28-frz', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
  assert.equal(fAnchor.destroyed, false, 'lazy check during openStream must NOT cancel freeze grace before buffered heartbeat drains (codex #1)')
  // Deliver buffered heartbeat inside grace -> survives without inflating EWMA to ~10 s (agy #5).
  fAnchor.emit('data', b4a.from('3\r\nok\n\r\n', 'ascii'))
  assert.equal(fAnchor.destroyed, false)
  // After baseline timeout (~60 ms) with no further heartbeats, watchdog must still fire promptly (not inflated to ~20 s!).
  await new Promise((r) => setTimeout(r, 120))
  assert.equal(fAnchor.destroyed, true, 'post-freeze buffered heartbeat must not inflate watchdog EWMA (agy #5)')
  await hFreeze.host.shutdown()
})

test('Fix 3 (punch admission): focused priority holds across cooldown retries, consistent aborts ignore unrelated cooldown, invite: never hijacks focus, open_error carries real retry_after_ms', async () => {
  const keyFocused = '1'.repeat(64)
  const keyBgRandom = '2'.repeat(64)
  const keyBgConsistent = '3'.repeat(64)
  const keyInvite = '4'.repeat(64)
  const punchOrder = []
  let dhtInst = null
  let releaseFocusedPunch = null

  const PriorityDHT = makeMockDhtClass({
    init (dht) {
      dhtInst = dht
      dht.randomized = true
      dht._randomPunchInterval = 120
      dht._randomPunches = 0
      dht._randomPunchLimit = 1
      dht._lastRandomPunch = Date.now() // Start INSIDE an active cooldown (reproduces agy #1!)
    },
    connect (target, opts) {
      const hex = b4a.toString(target, 'hex')
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      if (hex === keyBgConsistent || hex === keyInvite) {
        queueMicrotask(() => {
          assert.equal(opts.holepunch(2, 2, [], []), true)
          udx.emit('open')
        })
      } else if (hex === keyBgRandom) {
        setTimeout(() => {
          if (udx.destroyed) return
          if (!opts.holepunch(2, 3, [], [])) {
            udx.emit('error', Object.assign(new Error('Client aborted holepunch'), { code: 'HOLEPUNCH_ABORTED' }))
            return
          }
          punchOrder.push('bg')
          udx.emit('open')
        }, 5)
      } else if (hex === keyFocused) {
        // Slower findAndConnect (35 ms) — must STILL beat bg (5 ms) after cooldown expires!
        setTimeout(() => {
          if (udx.destroyed) return
          if (!opts.holepunch(2, 3, [], [])) {
            udx.emit('error', Object.assign(new Error('Client aborted holepunch'), { code: 'HOLEPUNCH_ABORTED' }))
            return
          }
          punchOrder.push('focused')
          this._randomPunches = 1
          releaseFocusedPunch = () => {
            this._randomPunches = 0
            this._lastRandomPunch = Date.now()
            udx.emit('open')
          }
        }, 35)
      }
      return udx
    }
  })

  const h = makeHarness(PriorityDHT, { hostOptions: { randomPunchIntervalMs: 120, focusedYieldMs: 1000 } })
  const pBg = h.openStream(1, { gatewayId: '685e575a-bg', targetKey: keyBgRandom, focused: false, timeoutMs: 3000 })
  const pFoc = h.openStream(2, { gatewayId: 'f7cabb28-foc', targetKey: keyFocused, focused: true, timeoutMs: 3000 })
  const pCons = h.openStream(3, { gatewayId: '99999999-cons', targetKey: keyBgConsistent, focused: false, timeoutMs: 2000 })
  assert.equal((await pCons).op, 'opened')
  // An invite: redemption with focused:true must NOT hijack focusedGatewayId from f7cabb28-foc!
  assert.equal((await h.openStream(4, { gatewayId: 'invite:deadbeef', targetKey: keyInvite, focused: true, keepalive: false, timeoutMs: 2000 })).op, 'opened')

  // Wait for active cooldown (120 ms) to expire + focused findAndConnect (35 ms).
  const waitUntil = Date.now() + 1000
  while (!releaseFocusedPunch && Date.now() < waitUntil) await new Promise((r) => setTimeout(r, 15))
  assert.deepEqual(punchOrder, ['focused'], 'focused gateway must win AFTER cooldown retry (agy #1) and after invite: redemption (agy #4)')
  releaseFocusedPunch()
  assert.equal((await pFoc).op, 'opened')
  assert.equal((await pBg).op, 'opened')
  assert.deepEqual(punchOrder, ['focused', 'bg'])

  const fullDiag = await h.getFullDiagnostics()
  assert.equal(fullDiag.gateways.some((g) => g.gateway_prefix.startsWith('invite')), false, 'invite: must never enter gateway summaries')
  assert.equal(fullDiag.gateways.find((g) => g.gateway_prefix === 'f7cabb28')?.focused, true)
  await h.host.shutdown()

  // Part B (codex #2 / agy #2): consistent (2,2) HOLEPUNCH_ABORTED with ACTIVE unrelated random-punch cooldown
  // MUST retry in ~1 s (NOT 20.25 s!), and if it exhausts budget, open_error MUST NOT carry retry_after_ms.
  let consistentAttempts = 0
  let tFirstFail = 0
  let tSecondAttempt = 0
  let alwaysFail = false
  const ConsistentCooldownDHT = makeMockDhtClass({
    init (dht) {
      dht.randomized = false
      dht._randomPunchInterval = 20000
      dht._randomPunches = 0
      dht._randomPunchLimit = 1
      dht._lastRandomPunch = Date.now() // Unrelated random punch JUST completed!
    },
    connect (target, opts) {
      consistentAttempts += 1
      if (consistentAttempts === 2) tSecondAttempt = Date.now()
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      queueMicrotask(() => {
        assert.equal(opts.holepunch(2, 2, [], []), true)
        if (alwaysFail || consistentAttempts === 1) {
          if (consistentAttempts === 1) tFirstFail = Date.now()
          udx.emit('error', Object.assign(new Error('Holepunch aborted'), { code: 'HOLEPUNCH_ABORTED' }))
        } else {
          udx.emit('open')
        }
      })
      return udx
    }
  })

  const h2 = makeHarness(ConsistentCooldownDHT, { hostOptions: { randomPunchIntervalMs: 20000 } })
  const res = await h2.openStream(1, { gatewayId: '685e575a-cons', targetKey: keyBgConsistent, timeoutMs: 25000 })
  assert.equal(res.op, 'opened', 'consistent abort must succeed despite active unrelated random-punch cooldown')
  assert.equal(consistentAttempts, 2)
  assert.ok(tSecondAttempt - tFirstFail >= 800 && tSecondAttempt - tFirstFail < 3500)

  // Exhausted consistent abort omits retry_after_ms; random-punch abort carries real remaining cooldown.
  alwaysFail = true
  const consErr = await h2.openStream(2, { gatewayId: '685e575a-cons', targetKey: keyBgConsistent, timeoutMs: 500 })
  assert.equal(consErr.op, 'open_error')
  assert.equal(consErr.retry_after_ms, undefined, 'consistent abort must not attach random-punch retry_after_ms')
  await h2.host.shutdown()

  // Random-punch abort during active 20 s cooldown reports real remaining retry_after_ms on open_error.
  const RandomFailDHT = makeMockDhtClass({
    init (dht) {
      dht.randomized = true
      dht._randomPunchInterval = 20000
      dht._randomPunches = 0
      dht._randomPunchLimit = 1
      dht._lastRandomPunch = Date.now() - 12000 // ~8 s remaining
    },
    connect (target, opts) {
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      queueMicrotask(() => {
        opts.holepunch(2, 3, [], [])
        udx.emit('error', Object.assign(new Error('Client aborted holepunch'), { code: 'HOLEPUNCH_ABORTED' }))
      })
      return udx
    }
  })
  const h3 = makeHarness(RandomFailDHT, { hostOptions: { randomPunchIntervalMs: 20000 } })
  const randErr = await h3.openStream(1, { gatewayId: '685e575a-rnd', targetKey: keyBgRandom, timeoutMs: 500 })
  assert.equal(randErr.op, 'open_error')
  assert.ok(randErr.retry_after_ms >= 5000 && randErr.retry_after_ms <= 9000, `expected ~8 s remaining retry_after_ms, got ${randErr.retry_after_ms}`)
  await h3.host.shutdown()
})

test('Fix 5 (1000-event ring, targetGateways pruning & 64 KiB cap, sid, hooks_disabled): handles 1,050 closed targets without crashing', async () => {
  const seed = '9'.repeat(64)
  const FastFailDHT = makeMockDhtClass({
    init (dht) { dht.randomized = false; dht.firewalled = true },
    connect (target) {
      const udx = makeFakeUdx()
      udx.remotePublicKey = b4a.from(target)
      queueMicrotask(() => udx.emit('error', Object.assign(new Error('not found'), { code: 'PEER_NOT_FOUND' })))
      return udx
    }
  })

  let tick = 1_765_122_000_000
  const h = makeHarness(FastFailDHT, { hostOptions: { now: () => { tick += 5; return tick } } })

  // Codex #5 reproduction: 1,050 sequential distinct failed-and-closed targets must NEVER exceed 64 KiB!
  for (let i = 1; i <= 1050; i++) {
    const hex8 = i.toString(16).padStart(8, '0')
    const tk = i.toString(16).padStart(64, '0')
    const rep = await h.openStream(i, { gatewayId: `${hex8}-gw`, targetKey: tk, deviceSeed: seed, timeoutMs: 1000 })
    assert.equal(rep.op, 'open_error')
    if (i <= 1048) {
      h.sendToWorklet(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: `${hex8}-gw`, reason: 'reconnect' }))
    }
  }
  const susP = h.waitControl((m) => m.op === 'suspended' && m.req_id === 901)
  h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 901 }))
  await susP
  const resP = h.waitControl((m) => m.op === 'resumed' && m.req_id === 902)
  h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 902 }))
  await resP

  const full = await h.getFullDiagnostics()
  assert.equal(full.events.length, 1000)
  assert.ok(full.dropped_events >= 1000)
  assert.ok(full.pages >= 2)
  assert.ok(full.gateways.length <= 64, `gateway summaries must be pruned/capped (got ${full.gateways.length})`)
  for (let i = 1; i < full.events.length; i++) {
    assert.ok(full.events[i].seq > full.events[i - 1].seq)
  }
  assert.ok(full.events.some((e) => e.event === 'dial_error' && typeof e.sid === 'number' && e.sid > 0), 'worklet events must carry sid')
  assert.ok(full.events.some((e) => e.event === 'gateway_close' && e.reason === 'reconnect'))
  assert.ok(full.events.some((e) => e.event === 'suspend'))
  assert.ok(full.events.some((e) => e.event === 'resume'))
  // FastFailDHT omits private HyperDHT fields -> must emit `hooks_disabled` (checked on a fresh host before ring eviction).
  const hHooks = makeHarness(FastFailDHT)
  await hHooks.openStream(1, { gatewayId: 'f7cabb28-hk', targetKey: 'a'.repeat(64), deviceSeed: seed, timeoutMs: 1000 })
  const hookDiag = await hHooks.getFullDiagnostics()
  assert.ok(hookDiag.events.some((e) => e.event === 'hooks_disabled' && e.reason === 'hooks_unavailable'))
  await hHooks.host.shutdown()

  assert.ok(!JSON.stringify(full).includes(seed))
  await h.host.shutdown()
})

test('C2 regressions (agy #1/#4/#5, claude M2/m2, codex #1/#2/#4/#5)', async (t) => {
  const seed = '7'.repeat(64)

  // 1. agy BLOCKER (busy-spin): focused F parked in dialQueue past focusedYieldMs (PEER_BUSY 20s)
  //    must NOT cause unfocused B to spin in a 0 ms retry loop!
  await t.test('agy #1: focused F parked in dialQueue past focusedYieldMs does not busy-spin unfocused B', async () => {
    const keyF = 'f'.repeat(64)
    const keyB = 'b'.repeat(64)
    let bConnects = 0
    let fakeNow = 1_765_123_000_000
    const SpinDHT = makeMockDhtClass({
      init (dht) {
        dht.randomized = true
        dht._randomPunchInterval = 20000
        dht._randomPunches = 0
        dht._randomPunchLimit = 1
        dht._lastRandomPunch = 0
      },
      connect (target, opts) {
        const hex = b4a.toString(target, 'hex')
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        queueMicrotask(() => {
          if (udx.destroyed) return
          if (hex === keyF) {
            assert.equal(opts.holepunch(2, 3, [], []), true)
            udx.emit('error', Object.assign(new Error('Peer busy'), { code: 'PEER_BUSY' }))
          } else {
            bConnects += 1
            if (bConnects > 25) return // Cap runaway spin in test reproduction so node exits cleanly
            if (!opts.holepunch(2, 3, [], [])) {
              udx.emit('error', Object.assign(new Error('Client aborted holepunch'), { code: 'HOLEPUNCH_ABORTED' }))
              return
            }
            udx.emit('open')
          }
        })
        return udx
      }
    })
    const h = makeHarness(SpinDHT, {
      hostOptions: { now: () => fakeNow, randomPunchIntervalMs: 20000, focusedYieldMs: 5000 }
    })
    h.sendToWorklet(encodeControl({
      op: 'open', proto: 1, req_id: 1, stream_id: 1, gateway_id: 'f7cabb28-foc',
      target_key: keyF, device_seed: seed, focused: true, timeout_ms: 45000
    }))
    await new Promise((r) => setTimeout(r, 20))
    assert.equal(h.host.stats().queuedDialCount, 1, 'F must be parked in dialQueue waiting on PEER_BUSY')
    // Advance clock past focusedYieldMs (6 s > 5 s) while F is still parked in dialQueue until +20.25 s!
    fakeNow += 6000
    const pB = h.openStream(2, { gatewayId: '685e575a-bg', targetKey: keyB, deviceSeed: seed, focused: false, timeoutMs: 45000 })
    await new Promise((r) => setTimeout(r, 80))
    assert.ok(bConnects <= 2, `unfocused B must NOT busy-spin while F is parked in dialQueue (saw ${bConnects} connects)`)
    const diag = await h.getFullDiagnostics()
    const bRetries = diag.events.filter((e) => e.gateway_prefix === '685e575a' && e.event === 'dial_retry')
    assert.ok(bRetries.length <= 2, `expected bounded dial_retry for B, got ${bRetries.length}`)
    assert.ok(bRetries.every((e) => e.retry_delay_ms > 0), `retry_delay_ms must be > 0 (no 0 ms spin): ${JSON.stringify(bRetries)}`)
    // Closing focused F immediately unblocks B!
    h.sendToWorklet(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: 'f7cabb28-foc', reason: 'disconnect' }))
    assert.equal((await pB).op, 'opened', 'B must wake up and open once focused F closes')
    await h.host.shutdown()
  })

  // 2. claude MAJOR-2 (liveness-gated retry:false):
  await t.test('claude M2: retry:false applies only when route liveness is unknown', async () => {
    const keyLive = '1'.repeat(64)
    const keyNoAnchor = '2'.repeat(64)
    let fakeNow = 1_765_123_100_000
    let dropSingleShotOnly = false
    const mock = makeRouteMockDht({
      async onRequest (_msg, to, opts) {
        if (dropSingleShotOnly && opts?.retry === false) {
          throw Object.assign(new Error('Single-shot packet lost'), { code: 'REQUEST_TIMEOUT' })
        }
        return { value: b4a.alloc(0), from: to, to }
      }
    })
    const h = makeHarness(mock.DHT, { hostOptions: { now: () => fakeNow, keepaliveHeartbeatTimeoutMs: 35000 } })
    assert.equal((await h.openStream(1, { gatewayId: 'f7cabb28-lv', targetKey: keyLive, deviceSeed: seed, keepalive: true })).op, 'opened')
    await new Promise((r) => setTimeout(r, 25))
    const liveAnchor = mock.anchorUdxs[0]
    fakeNow += 15000
    liveAnchor.emit('data', b4a.from('3\r\nok\n\r\n', 'ascii'))
    // Heartbeat just arrived (age 2 s <= 15 s + 5 s): reuse probe MUST keep default retries (retry !== false).
    fakeNow += 2000
    mock.requestOptsSeen.length = 0
    dropSingleShotOnly = true
    assert.equal((await h.openStream(2, { gatewayId: 'f7cabb28-lv', targetKey: keyLive, deviceSeed: seed, keepalive: true })).op, 'opened')
    assert.equal(mock.requestOptsSeen.length, 1)
    assert.notEqual(mock.requestOptsSeen[0].retry, false, 'fresh open anchor must keep HyperDHT default retries (claude MAJOR-2)')
    assert.equal(liveAnchor.destroyed, false, 'single-packet drop tolerance must preserve anchor')

    // Heartbeat overdue (age 22 s > 15 s + 5 s, still < 35 s watchdog): liveness unknown -> MUST pass retry:false!
    fakeNow += 20000
    mock.requestOptsSeen.length = 0
    dropSingleShotOnly = false
    assert.equal((await h.openStream(3, { gatewayId: 'f7cabb28-lv', targetKey: keyLive, deviceSeed: seed, keepalive: true })).op, 'opened')
    assert.equal(mock.requestOptsSeen[0].retry, false, 'overdue heartbeat must apply retry:false bounded probe')

    // Route with no open anchor (keepalive: false): liveness unknown -> MUST pass retry:false!
    assert.equal((await h.openStream(4, { gatewayId: '685e575a-na', targetKey: keyNoAnchor, deviceSeed: seed, keepalive: false })).op, 'opened')
    mock.requestOptsSeen.length = 0
    assert.equal((await h.openStream(5, { gatewayId: '685e575a-na', targetKey: keyNoAnchor, deviceSeed: seed, keepalive: false })).op, 'opened')
    assert.equal(mock.requestOptsSeen[0].retry, false, 'route without open anchor must apply retry:false bounded probe')
    await h.host.shutdown()
  })

  // 3. codex #1 (freeze-expiry single-flight): two concurrent opens after freeze grace expires perform ONE recovery punch!
  await t.test('codex #1: concurrent dials after freeze perform at most one recovery punch', async () => {
    const keyFrz = '3'.repeat(64)
    let fakeNow = 1_765_123_200_000
    let releasePunch = null
    const mock = makeRouteMockDht({
      async onFreshPunch (n) {
        if (n === 2) await new Promise((r) => { releasePunch = r })
      }
    })
    const h = makeHarness(mock.DHT, { hostOptions: { now: () => fakeNow, keepaliveHeartbeatTimeoutMs: 60 } })
    assert.equal((await h.openStream(1, { gatewayId: 'f7cabb28-fsf', targetKey: keyFrz, deviceSeed: seed, keepalive: true })).op, 'opened')
    await new Promise((r) => setTimeout(r, 20))
    const a = mock.anchorUdxs[0]
    fakeNow += 20
    a.emit('data', b4a.from('3\r\nok\n\r\n', 'ascii'))
    // Jump past freeze overdue -> open 2 streams immediately (reproduces handleOpen granting grace + startConnectAttempt cancelling it!).
    fakeNow += 10_000
    const p1 = h.openStream(2, { gatewayId: 'f7cabb28-fsf', targetKey: keyFrz, deviceSeed: seed, keepalive: true })
    const p2 = h.openStream(3, { gatewayId: 'f7cabb28-fsf', targetKey: keyFrz, deviceSeed: seed, keepalive: true })
    await new Promise((r) => setTimeout(r, 20))
    assert.equal(a.destroyed, false, 'freeze grace must keep healthy anchor alive during concurrent opens')
    const [r1, r2] = await Promise.all([p1, p2])
    assert.equal(r1.op, 'opened')
    assert.equal(r2.op, 'opened')
    assert.equal(mock.freshPunches, 1, 'healthy route during freeze grace must reuse without punching')
    // Now advance past grace deadline without heartbeat -> two concurrent opens must single-flight ONE punch!
    fakeNow += 100
    const p3 = h.openStream(4, { gatewayId: 'f7cabb28-fsf', targetKey: keyFrz, deviceSeed: seed, keepalive: true })
    const p4 = h.openStream(5, { gatewayId: 'f7cabb28-fsf', targetKey: keyFrz, deviceSeed: seed, keepalive: true })
    await new Promise((r) => setTimeout(r, 25))
    assert.equal(mock.freshPunches, 2, 'two concurrent dials after expired freeze grace must perform ONLY ONE recovery punch (codex #1)')
    assert.ok(releasePunch)
    releasePunch()
    const [r3, r4] = await Promise.all([p3, p4])
    assert.equal(r3.op, 'opened')
    assert.equal(r4.op, 'opened')
    await h.host.shutdown()
  })

  // 4. codex #2 (no fabricated 30 s retry_after_ms floor for HOLEPUNCH_DOUBLE_RANDOMIZED_NATS):
  await t.test('codex #2: HOLEPUNCH_DOUBLE_RANDOMIZED_NATS omits fabricated 30 s retry_after_ms', async () => {
    const DoubleNatDHT = makeMockDhtClass({
      init (dht) { dht.randomized = true; dht._randomPunchInterval = 20000; dht._randomPunches = 0; dht._lastRandomPunch = 0 },
      connect (target) {
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        queueMicrotask(() => udx.emit('error', Object.assign(new Error('Both sides behind symmetric NAT'), { code: 'HOLEPUNCH_DOUBLE_RANDOMIZED_NATS' })))
        return udx
      }
    })
    const h = makeHarness(DoubleNatDHT)
    const err = await h.openStream(1, { gatewayId: '685e575a-dn', targetKey: '4'.repeat(64), deviceSeed: seed, timeoutMs: 1000 })
    assert.equal(err.op, 'open_error')
    assert.equal(err.code, 'HOLEPUNCH_DOUBLE_RANDOMIZED_NATS')
    assert.equal(err.retry_after_ms, undefined, 'HOLEPUNCH_DOUBLE_RANDOMIZED_NATS without spent cooldown must NOT fabricate retry_after_ms: 30000 (codex #2)')
    await h.host.shutdown()
  })

  // 5. codex #4 / claude m3 / CS1 #4+#5 (nonReusableTargets capped at 64 across gateways and invites):
  await t.test('codex #4 / claude m3 / CS1: nonReusableTargets stays capped at 64 across gateways and invites', async () => {
    const mock = makeRouteMockDht({ serverReusable: false })
    const h = makeHarness(mock.DHT)
    for (let i = 1; i <= 80; i++) {
      const hex8 = i.toString(16).padStart(8, '0')
      const tk = i.toString(16).padStart(64, '0')
      assert.equal((await h.openStream(i, { gatewayId: `${hex8}-nr`, targetKey: tk, deviceSeed: seed, keepalive: false })).op, 'opened')
      await new Promise((r) => setImmediate(r))
      h.sendToWorklet(encodeReset(i, 'done'))
    }
    assert.equal(h.host.stats().nonReusableTargetCount, 64, `nonReusableTargets must be capped at 64 (got ${h.host.stats().nonReusableTargetCount})`)
    for (let i = 101; i <= 180; i++) {
      const tk = i.toString(16).padStart(64, '0')
      assert.equal((await h.openStream(i, { gatewayId: `invite:k${i}`, targetKey: tk, deviceSeed: seed, keepalive: false })).op, 'opened')
      await new Promise((r) => setImmediate(r))
      h.sendToWorklet(encodeReset(i, 'done'))
    }
    assert.equal(h.host.stats().nonReusableTargetCount, 64, `nonReusableTargets must stay capped at 64 across invites (got ${h.host.stats().nonReusableTargetCount})`)
    assert.equal(h.host.stats().publishedTargetCount, undefined, 'dead publishedTargetCount must be removed')
    await h.host.shutdown()
  })

  // 6. agy #4 (anchor staleCallerSocket must close anchor.udx so retryRoute cannot fall through to findAndConnect/holepunch):
  await t.test('agy #4: anchor staleCallerSocket destroys anchor.udx instead of falling through', async () => {
    const keyA4 = '5'.repeat(64)
    const sock1 = makeMockSocket('a4-sock1')
    const sock2 = makeMockSocket('a4-sock2')
    let anchorFellThrough = false
    let anchorHolepunchCalled = false
    let releaseAnchorPreHs = null
    let anchorPreHsStarted = false
    const mock = makeRouteMockDht({ getSocket: () => sock1 })
    const BaseDHT = mock.DHT
    let connectCount = 0
    class StaleAnchorDHT extends BaseDHT {
      connect (target, opts) {
        connectCount += 1
        if (connectCount !== 2) return super.connect(target, opts)
        // Connect #2 is the keepalive anchor paused before peerHandshake (simulating handshake.send()).
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        const session = this.session()
        ;(async () => {
          const cached = this._socketPool.routes.get(target)
          anchorPreHsStarted = true
          await new Promise((r) => { releaseAnchorPreHs = r })
          if (cached) {
            try { await this._router.peerHandshake(target, { socket: cached.socket, session }, cached.address) } catch {}
          }
          if (!udx.destroyed) {
            anchorFellThrough = true
            if (opts.holepunch) { opts.holepunch(2, 2, [], []); anchorHolepunchCalled = true }
          }
        })()
        return udx
      }
    }
    const h = makeHarness(StaleAnchorDHT)
    assert.equal((await h.openStream(1, { gatewayId: 'f7cabb28-a4', targetKey: keyA4, deviceSeed: seed, keepalive: true })).op, 'opened')
    await new Promise((r) => setTimeout(r, 25))
    assert.equal(anchorPreHsStarted, true)
    mock.routesMap.set(keyA4, { socket: sock2, address: { host: '127.0.0.1', port: 42009 }, gc () {}, _hermesRouteGen: 999 })
    releaseAnchorPreHs()
    await new Promise((r) => setTimeout(r, 25))
    assert.equal(anchorFellThrough, false, 'staleCallerSocket anchor must destroy anchor.udx instead of falling through to findAndConnect (agy #4)')
    assert.equal(anchorHolepunchCalled, false, 'staleCallerSocket anchor must never reach holepunch')
    await h.host.shutdown()
  })

  // 7. claude m2 (monotonic mono_ms immune to wall-clock backwards step):
  await t.test('claude m2: mono_ms stays monotonic across backwards wall-clock step', async () => {
    let fakeWall = 1_765_124_000_000
    let fakeMono = 1000
    const mock = makeRouteMockDht()
    const h = makeHarness(mock.DHT, { hostOptions: { now: () => fakeWall, monoNow: () => fakeMono } })
    assert.equal((await h.openStream(1, { gatewayId: 'f7cabb28-mn', targetKey: '6'.repeat(64), deviceSeed: seed, keepalive: false })).op, 'opened')
    fakeWall -= 3_600_000 // Wall clock jumps BACKWARDS by 1 hour (NTP step)!
    fakeMono += 250 // Monotonic clock advances by +250 ms.
    assert.equal((await h.openStream(2, { gatewayId: 'f7cabb28-mn', targetKey: '6'.repeat(64), deviceSeed: seed, keepalive: false })).op, 'opened')
    const diag = await h.getFullDiagnostics()
    const oks = diag.events.filter((e) => e.event === 'dial_ok' || e.event === 'route_reuse_try')
    assert.ok(oks.length >= 2)
    assert.ok(oks[oks.length - 1].mono_ms >= 250, `mono_ms must track monotonic clock across wall-clock step (got ${oks[oks.length - 1].mono_ms})`)
    await h.host.shutdown()
  })
})

test('C3 review regressions: freeze data-first EWMA, Bare default clock, route_publish sid, post-suspend/close single-flight, rc.4 unsupported-keepalive 1-retry probe, focus switch wake, and retryAt reset', async (t) => {
  const seed = '8'.repeat(64)

  // 1. codex #1: buffered heartbeat after freeze must NOT inflate watchdog EWMA in EITHER
  //    data-first or timer-first callback order, while retaining initial slow-server learning.
  await t.test('codex #1: freeze-buffered heartbeat excluded from EWMA (data-first and timer-first)', async () => {
    const targetKey = 'a'.repeat(64)

    // (a) Data-first delivery: 15 s cadence -> 60 s freeze -> buffered heartbeat arrives BEFORE timer ->
    //     miss heartbeats for 36 s -> watchdog MUST trip at 35 s (NOT inflated to 65 s!).
    let fakeNow = 1_765_130_000_000
    const mockDataFirst = makeRouteMockDht({ getSocket: () => makeMockSocket('df-sock') })
    const hDf = makeHarness(mockDataFirst.DHT, {
      hostOptions: { now: () => fakeNow, keepaliveHeartbeatTimeoutMs: 35000 }
    })
    assert.equal((await hDf.openStream(1, { gatewayId: 'f7cabb28-df', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
    await new Promise((r) => setTimeout(r, 20))
    const aDf = mockDataFirst.anchorUdxs[0]
    assert.ok(aDf && !aDf.destroyed)
    // Establish 15 s server cadence on heartbeat #2.
    fakeNow += 15_000
    aDf.emit('data', b4a.from('3\r\nok\n\r\n', 'ascii'))
    // Simulate 60 s OS freeze: deliver buffered heartbeat BEFORE overdue timer/lazy check fires!
    fakeNow += 60_000
    aDf.emit('data', b4a.from('3\r\nok\n\r\n', 'ascii'))
    assert.equal(aDf.destroyed, false, 'buffered heartbeat must keep anchor alive')
    // Miss heartbeats for 36 s (> 35 s baseline timeout, < 65 s inflated timeout) -> lazy watchdog check MUST trip!
    fakeNow += 36_000
    assert.equal((await hDf.openStream(2, { gatewayId: 'f7cabb28-df', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
    assert.equal(aDf.destroyed, true, 'data-first freeze heartbeat must NOT inflate watchdog timeout from 35 s to 65 s (codex #1)')
    await hDf.host.shutdown()

    // (b) Timer-first delivery: same 15 s cadence -> 60 s freeze -> overdue check grants freeze grace FIRST ->
    //     buffered heartbeat arrives inside grace -> miss heartbeats for 36 s -> watchdog MUST trip at 35 s!
    fakeNow = 1_765_131_000_000
    const mockTimerFirst = makeRouteMockDht({ getSocket: () => makeMockSocket('tf-sock') })
    const hTf = makeHarness(mockTimerFirst.DHT, {
      hostOptions: { now: () => fakeNow, keepaliveHeartbeatTimeoutMs: 35000 }
    })
    assert.equal((await hTf.openStream(1, { gatewayId: 'f7cabb28-tf', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
    await new Promise((r) => setTimeout(r, 20))
    const aTf = mockTimerFirst.anchorUdxs[0]
    fakeNow += 15_000
    aTf.emit('data', b4a.from('3\r\nok\n\r\n', 'ascii'))
    fakeNow += 60_000
    // Trigger overdue watchdog check BEFORE buffered heartbeat drains (enters freeze grace).
    assert.equal((await hTf.openStream(2, { gatewayId: 'f7cabb28-tf', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
    assert.equal(aTf.destroyed, false, 'overdue check must grant freeze grace before tripping')
    fakeNow += 100
    aTf.emit('data', b4a.from('3\r\nok\n\r\n', 'ascii'))
    fakeNow += 36_000
    assert.equal((await hTf.openStream(3, { gatewayId: 'f7cabb28-tf', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
    assert.equal(aTf.destroyed, true, 'timer-first freeze heartbeat must NOT inflate watchdog timeout (codex #1)')
    await hTf.host.shutdown()

    // (c) Initial slow-server learning (heartbeat #2 at 60 s inside 65 s window) MUST still be learned!
    fakeNow = 1_765_132_000_000
    const mockSlow = makeRouteMockDht({ getSocket: () => makeMockSocket('slw-sock') })
    const hSlow = makeHarness(mockSlow.DHT, {
      hostOptions: { now: () => fakeNow, keepaliveHeartbeatTimeoutMs: 35000 }
    })
    assert.equal((await hSlow.openStream(1, { gatewayId: 'f7cabb28-sl', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
    await new Promise((r) => setTimeout(r, 20))
    const aSlow = mockSlow.anchorUdxs[0]
    fakeNow += 60_000
    aSlow.emit('data', b4a.from('3\r\nok\n\r\n', 'ascii'))
    // Learned interval = 60 s -> timeout = 125 s. At +70 s anchor must stay alive!
    fakeNow += 70_000
    assert.equal((await hSlow.openStream(2, { gatewayId: 'f7cabb28-sl', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
    assert.equal(aSlow.destroyed, false, 'initial slow-server 60 s cadence must still be learned')
    await hSlow.host.shutdown()
  })

  // 2. codex #2 / claude NIT-1 / C4: under Bare (no performance/process) the default diagnostic clock
  // is a pure-JS clock that never goes backwards and keeps advancing after a backwards wall step.
  await t.test('C4: default clock under Bare-shaped globals is monotonic without a native addon; Node keeps its clock', async () => {
    let wall = 1_765_133_000_000
    const clock = resolveDefaultMonoNow({ perf: null, proc: null, wallNow: () => wall })
    assert.equal(clock(), 0)
    wall += 1000
    assert.equal(clock(), 1000)
    wall -= 3_600_000 // NTP step back 1 h
    assert.equal(clock(), 1000, 'must not go backwards')
    wall += 500
    assert.equal(clock(), 1500, 'must advance again on the next forward tick')
    const origDateNow = Date.now
    const origModuleLoad = Module._load
    // Node default selection: keeps Node's monotonic clock across a Date.now step and loads no native clock addon.
    let nodeWall = 1_765_134_000_000
    let nodeBareLoads = 0
    let hNode = null
    try {
      Date.now = () => nodeWall
      Module._load = function (request, parent, isMain) {
        if (request === 'bare-hrtime') { nodeBareLoads += 1 } // removed dependency must never be required
        return origModuleLoad.call(this, request, parent, isMain)
      }
      const mock = makeRouteMockDht()
      hNode = makeHarness(mock.DHT)
      assert.equal((await hNode.openStream(1, { gatewayId: 'f7cabb28-nd', targetKey: 'c'.repeat(64), deviceSeed: seed, keepalive: false })).op, 'opened')
      await new Promise((r) => setTimeout(r, 15))
      nodeWall -= 3_600_000
      assert.equal((await hNode.openStream(2, { gatewayId: 'f7cabb28-nd', targetKey: 'c'.repeat(64), deviceSeed: seed, keepalive: false })).op, 'opened')
      const diag = await hNode.getFullDiagnostics()
      const oks = diag.events.filter((e) => e.event === 'dial_ok')
      assert.equal(nodeBareLoads, 0, 'no native clock addon is required')
      assert.ok(oks[oks.length - 1].mono_ms >= oks[0].mono_ms && oks[oks.length - 1].mono_ms >= 10, `Node default mono_ms must advance monotonically across -1h wall jump (got ${oks.map((e) => e.mono_ms)})`)
    } finally {
      if (hNode) await hNode.host.shutdown().catch(() => {})
      Module._load = origModuleLoad
      Date.now = origDateNow
    }
  })

  // 3. codex #3 (worklet): route_publish must carry `sid` correlating with fresh dial_ok.
  await t.test('codex #3: route_publish carries sid correlating with the publishing stream', async () => {
    const targetKey = 'd'.repeat(64)
    let activeSock = makeMockSocket('rp-sock-1')
    const mock = makeRouteMockDht({ getSocket: () => activeSock })
    const h = makeHarness(mock.DHT)
    assert.equal((await h.openStream(17, { gatewayId: 'f7cabb28-rp', targetKey, deviceSeed: seed, keepalive: false })).op, 'opened')
    // Force a replacement publish on stream 23 via invalidate_routes.
    h.sendToWorklet(encodeControl({ op: 'invalidate_routes', proto: 1, gateway_id: 'f7cabb28-rp', reason: 'liveness_failed' }))
    activeSock = makeMockSocket('rp-sock-2')
    assert.equal((await h.openStream(23, { gatewayId: 'f7cabb28-rp', targetKey, deviceSeed: seed, keepalive: false })).op, 'opened')
    const diag = await h.getFullDiagnostics()
    const pubs = diag.events.filter((e) => e.event === 'route_publish')
    assert.equal(pubs.length, 2)
    assert.equal(pubs[0].sid, 17, `fresh route_publish must carry sid=17 (got ${JSON.stringify(pubs[0])})`)
    assert.ok(pubs[0].route_gen >= 1)
    assert.equal(pubs[1].sid, 23, `replacement route_publish must carry sid=23 (got ${JSON.stringify(pubs[1])})`)
    assert.ok(pubs[1].route_gen > pubs[0].route_gen)
    await h.host.shutdown()
  })

  // 4. claude MINOR-1: single-flight recovery after suspend AND after close_gateway.
  await t.test('claude MINOR-1: concurrent recovery dials after suspend or close_gateway remain single-flight', async () => {
    const targetKey = 'e'.repeat(64)
    let holdPunch = false
    let releasePunch = null
    const mock = makeRouteMockDht({
      async onFreshPunch () {
        if (holdPunch) await new Promise((r) => { releasePunch = r })
      }
    })
    const h = makeHarness(mock.DHT)

    // Warm route + open anchor.
    assert.equal((await h.openStream(1, { gatewayId: 'f7cabb28-sf', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
    await new Promise((r) => setTimeout(r, 20))
    assert.equal(mock.freshPunches, 1)

    // (a) Suspend + resume -> 2 concurrent dials MUST single-flight into 1 punch (0 REPLACED)!
    const suspAck = h.waitControl((m) => m.op === 'suspended' && m.req_id === 701)
    h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 701 }))
    await suspAck
    const resAck = h.waitControl((m) => m.op === 'resumed' && m.req_id === 702)
    h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 702 }))
    await resAck

    holdPunch = true
    const p1 = h.openStream(2, { gatewayId: 'f7cabb28-sf', targetKey, deviceSeed: seed, keepalive: true })
    const p2 = h.openStream(3, { gatewayId: 'f7cabb28-sf', targetKey, deviceSeed: seed, keepalive: true })
    await new Promise((r) => setTimeout(r, 25))
    assert.equal(mock.freshPunches, 2, 'post-suspend concurrent dials must perform ONLY ONE recovery punch (claude MINOR-1)')
    assert.equal(h.host.stats().singleFlightFollowerCount, 1, 'second post-suspend dial must wait as single-flight follower')
    holdPunch = false
    releasePunch()
    const [r1, r2] = await Promise.all([p1, p2])
    assert.equal(r1.op, 'opened')
    assert.equal(r2.op, 'opened')
    await new Promise((r) => setTimeout(r, 25))

    // (b) close_gateway + route dropped -> 2 concurrent reconnect dials MUST single-flight into 1 punch!
    h.sendToWorklet(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: 'f7cabb28-sf', reason: 'reconnect' }))
    mock.routesMap.delete(targetKey)
    holdPunch = true
    releasePunch = null
    const p3 = h.openStream(4, { gatewayId: 'f7cabb28-sf', targetKey, deviceSeed: seed, keepalive: true })
    const p4 = h.openStream(5, { gatewayId: 'f7cabb28-sf', targetKey, deviceSeed: seed, keepalive: true })
    await new Promise((r) => setTimeout(r, 25))
    assert.equal(mock.freshPunches, 3, 'post-close_gateway concurrent dials must perform ONLY ONE recovery punch (claude MINOR-1)')
    assert.equal(h.host.stats().singleFlightFollowerCount, 1, 'second post-close_gateway dial must wait as single-flight follower')
    holdPunch = false
    releasePunch()
    const [r3, r4] = await Promise.all([p3, p4])
    assert.equal(r3.op, 'opened')
    assert.equal(r4.op, 'opened')
    await new Promise((r) => setTimeout(r, 25))

    const diag = await h.getFullDiagnostics()
    assert.equal(
      diag.events.filter((e) => e.event === 'keepalive_close' && e.error_code === 'REPLACED').length,
      0,
      'post-suspend and post-close_gateway single-flight recovery must cause 0 anchor REPLACED churn'
    )
    await h.host.shutdown()
  })

  // 5. claude MINOR-2: rc.4 servers without keepalive endpoint get 1 retry (~2 s) instead of retry:false.
  await t.test('claude MINOR-2: keepalive-unsupported rc.4 server gets 1-retry reuse probe instead of retry:false', async () => {
    const targetKey = 'f'.repeat(64)
    const mock = makeRouteMockDht({
      blockAnchorResponse: () => true
    })
    const h = makeHarness(mock.DHT)
    assert.equal((await h.openStream(1, { gatewayId: 'f7cabb28-rc4', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
    await new Promise((r) => setTimeout(r, 20))
    const a = mock.anchorUdxs[0]
    assert.ok(a, 'anchor dial must start against rc.4 server')
    // Server lacks keepalive endpoint -> returns 404 Not Found -> keepalive_unsupported recorded.
    a.emit('data', b4a.from('HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n', 'ascii'))
    await new Promise((r) => setTimeout(r, 15))
    assert.equal((await h.getDiagnostics('f7cabb28-rc4')).keepalive_state, 'unsupported')

    // Next reuse probe MUST NOT pass retry:false; it must allow 1 retry (retries: 1)!
    mock.requestOptsSeen.length = 0
    assert.equal((await h.openStream(2, { gatewayId: 'f7cabb28-rc4', targetKey, deviceSeed: seed, keepalive: true })).op, 'opened')
    assert.equal(mock.requestOptsSeen.length, 1)
    assert.notEqual(mock.requestOptsSeen[0].retry, false, 'keepalive-unsupported rc.4 server must NOT be penalized with single-packet retry:false (claude MINOR-2)')
    assert.equal(mock.requestOptsSeen[0].retries, 1, 'keepalive-unsupported rc.4 server must use 1 retry (~2 s)')
    await h.host.shutdown()
  })

  // 6. agy #1: focus switch (F -> B) while unfocused B waits on old F's yield timer wakes B immediately.
  await t.test('agy #1: focus switch F -> B wakes queued B instead of waiting for old F yield timer', async () => {
    const keyF = '1'.repeat(64)
    const keyB = '2'.repeat(64)
    let fAttempts = 0
    const FocusSwitchDHT = makeMockDhtClass({
      init (dht) {
        dht.randomized = true
        dht._randomPunchInterval = 1500
        dht._randomPunches = 0
        dht._lastRandomPunch = 0
        dht._socketPool = {
          routes: { _routes: new Map(), get (k) { return this._routes.get(b4a.toString(k, 'hex')) || null }, add () {} },
          lookup () { return null },
          setReusable () {}
        }
        dht._router = { async peerHandshake () { throw new Error('unused') } }
      },
      connect (target, opts) {
        const udx = makeFakeUdx()
        const keyHex = b4a.toString(target, 'hex')
        udx.remotePublicKey = b4a.from(target)
        queueMicrotask(() => {
          if (udx.destroyed) return
          if (keyHex === keyF) {
            fAttempts += 1
            if (fAttempts === 1) {
              // F fails transiently with consistent abort -> queues in dialQueue with retryAt = now + 1000 ms (waitForPunchCooldown = false? No, random punch!).
              const allowed = opts.holepunch ? opts.holepunch(3, 2, [], []) : true
              if (!allowed) { udx.emit('error', Object.assign(new Error('aborted'), { code: 'HOLEPUNCH_ABORTED' })); return }
              udx.emit('error', Object.assign(new Error('peer busy'), { code: 'PEER_BUSY' }))
              return
            }
            const allowed = opts.holepunch ? opts.holepunch(3, 2, [], []) : true
            if (!allowed) { udx.emit('error', Object.assign(new Error('aborted'), { code: 'HOLEPUNCH_ABORTED' })); return }
            udx.emit('open')
            return
          }
          // Gateway B: random punch succeeds once allowed.
          const allowed = opts.holepunch ? opts.holepunch(3, 2, [], []) : true
          if (!allowed) { udx.emit('error', Object.assign(new Error('aborted'), { code: 'HOLEPUNCH_ABORTED' })); return }
          udx.emit('open')
        })
        return udx
      }
    })
    const h = makeHarness(FocusSwitchDHT, { hostOptions: { randomPunchIntervalMs: 1500, focusedYieldMs: 1500 } })
    // Warm gateway B before testing unfocused B1 yielding to focused F (matching agy #1 repro).
    const openB0 = await h.openStream(1, { gatewayId: '685e575a-b', targetKey: keyB, deviceSeed: seed, focused: false, keepalive: false })
    assert.equal(openB0.op, 'opened')
    // Wait a tick and put a dummy route then evict it? Or simply publish route on B0 by triggering routes.add?
    // Even simpler: just have B1 yield directly in dialQueue as unfocused, then switch focus to B via B2!
    const pF = h.openStream(2, { gatewayId: 'f7cabb28-f', targetKey: keyF, deviceSeed: seed, focused: true, timeoutMs: 8000, keepalive: false })
    await new Promise((r) => setTimeout(r, 25))
    // F is now parked in dialQueue with PEER_BUSY (~1650 ms backoff) & waitForPunchCooldown = true.
    const t0 = Date.now()
    const pB1 = h.openStream(3, { gatewayId: '685e575a-b', targetKey: keyB, deviceSeed: seed, focused: false, timeoutMs: 8000, keepalive: false })
    await new Promise((r) => setTimeout(r, 30))
    // B1 yielded to F (waitForFocused = true, retryAt ≈ F.retryAt ≈ t0 + 1650 ms).
    // Now user switches focus from F to B!
    const pB2 = h.openStream(4, { gatewayId: '685e575a-b', targetKey: keyB, deviceSeed: seed, focused: true, timeoutMs: 8000, keepalive: false })
    const [rB1, rB2] = await Promise.all([pB1, pB2])
    const elapsedB = Date.now() - t0
    assert.equal(rB1.op, 'opened')
    assert.equal(rB2.op, 'opened')
    assert.ok(elapsedB < 700, `focus switch F -> B must wake queued B1 promptly instead of waiting for old F's ~1650 ms yield timer (took ${elapsedB} ms) (agy #1)`)
    await pF
    await h.host.shutdown()
  })

  // 7. agy #2: reset entry.retryAt / waitForPunchCooldown / waitForFocused when dispatching a retry
  //    so an unqueued Attempt-2+ PEER_BUSY still emits retry_after_ms (interval + margin).
  await t.test('agy #2: Attempt-2+ unqueued PEER_BUSY emits retry_after_ms after stale retryAt reset', async () => {
    const targetKey = '3'.repeat(64)
    let attempt = 0
    const RetryResetDHT = makeMockDhtClass({
      init (dht) {
        dht.randomized = false
        dht._randomPunchInterval = 20000
        dht._randomPunches = 0
        dht._lastRandomPunch = 0
      },
      connect (target, opts) {
        attempt += 1
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        queueMicrotask(() => {
          if (udx.destroyed) return
          if (opts.holepunch) opts.holepunch(2, 2, [], [])
          if (attempt === 1) {
            // Attempt 1: transient consistent abort -> retryAt = t0 + 1000 ms (within 15 s timeout).
            udx.emit('error', Object.assign(new Error('transient abort'), { code: 'HOLEPUNCH_ABORTED' }))
          } else {
            // Attempt 2: PEER_BUSY with insufficient remaining budget (< 20250 + 10000) to requeue!
            udx.emit('error', Object.assign(new Error('peer busy'), { code: 'PEER_BUSY' }))
          }
        })
        return udx
      }
    })
    const h = makeHarness(RetryResetDHT, { hostOptions: { randomPunchIntervalMs: 20000 } })
    // Timeout 15 s: Attempt 1 fails -> retryAt = t0 + 1000 (< 15000 - 10000 = 5000, so requeues!).
    // Attempt 2 runs at t0 + 1000 -> PEER_BUSY needs +20250 (> deadline - minBudget) -> fails immediately!
    const res = await h.openStream(1, { gatewayId: '685e575a-r2', targetKey, deviceSeed: seed, timeoutMs: 15000, keepalive: false })
    assert.equal(attempt, 2, 'must have dispatched Attempt 2')
    assert.equal(res.op, 'open_error')
    assert.equal(res.code, 'PEER_BUSY')
    assert.equal(res.retry_after_ms, 20250, `unqueued Attempt-2 PEER_BUSY must report interval+margin (20250), not omit due to stale retryAt (got ${res.retry_after_ms}) (agy #2)`)
    await h.host.shutdown()
  })
})

test('Cold-start Fix 1 (bounded bootstrap wait): awaits fullyBootstrapped/ready once per DHT, caps wait, charges deadline, ends early on suspend/close/cancel, emits boot_wait_ms once', async (t) => {
  const seed = '9'.repeat(64)

  await t.test('waits for fullyBootstrapped() on first dial, records boot_wait_ms on first dial event only, skips wait on later dials', async () => {
    let resolveBoot = null
    let connectCalls = 0
    let firstAttemptFails = true
    const BootDHT = makeMockDhtClass({
      init (dht) {
        dht.bootstrapped = false
        dht._randomPunchInterval = 50
        dht._lastRandomPunch = 0
        dht.fullyBootstrapped = () => new Promise((r) => {
          resolveBoot = () => { dht.bootstrapped = true; r() }
        })
      },
      connect (target) {
        connectCalls += 1
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        queueMicrotask(() => {
          if (udx.destroyed) return
          if (firstAttemptFails) {
            firstAttemptFails = false
            udx.emit('error', Object.assign(new Error('transient'), { code: 'HOLEPUNCH_ABORTED' }))
          } else {
            udx.emit('open')
          }
        })
        return udx
      }
    })
    const h = makeHarness(BootDHT, { hostOptions: { bootstrapWaitMs: 2500, randomPunchIntervalMs: 50 } })
    const p1 = h.openStream(1, { gatewayId: '17dad515-boot', targetKey: 'a'.repeat(64), deviceSeed: seed, timeoutMs: 5000, keepalive: false })
    await new Promise((r) => setTimeout(r, 60))
    assert.equal(connectCalls, 0, 'first dial must wait for fullyBootstrapped() before calling dht.connect()')
    assert.ok(resolveBoot, 'fullyBootstrapped() must have been invoked on DHT creation')
    resolveBoot()
    assert.equal((await p1).op, 'opened')
    assert.equal(connectCalls, 2, 'first dial must complete after retry once bootstrap resolves')

    // Second dial on the same DHT must NOT wait and must NOT emit boot_wait_ms.
    const t2 = Date.now()
    assert.equal((await h.openStream(2, { gatewayId: '17dad515-boot', targetKey: 'b'.repeat(64), deviceSeed: seed, timeoutMs: 5000, keepalive: false })).op, 'opened')
    assert.ok(Date.now() - t2 < 40, 'later dial must not wait for bootstrap')

    const diag = await h.getFullDiagnostics()
    const dialEvents = diag.events.filter((e) => e.event === 'dial_retry' || e.event === 'dial_ok')
    const firstRetry = dialEvents.find((e) => e.sid === 1 && e.event === 'dial_retry')
    const firstOk = dialEvents.find((e) => e.sid === 1 && e.event === 'dial_ok')
    const secondOk = dialEvents.find((e) => e.sid === 2 && e.event === 'dial_ok')
    assert.ok(firstRetry && typeof firstRetry.boot_wait_ms === 'number' && firstRetry.boot_wait_ms >= 40, `first dial event must carry boot_wait_ms >= 40 (got ${JSON.stringify(firstRetry)})`)
    assert.equal(firstOk?.boot_wait_ms, undefined, 'boot_wait_ms must not repeat on subsequent events of the same dial')
    assert.equal(secondOk?.boot_wait_ms, undefined, 'later dials after bootstrap must omit boot_wait_ms')
    await h.host.shutdown()
  })

  await t.test('caps wait at bootstrapWaitMs when ready() never resolves, proceeds to dial, and does not re-wait on later dials', async () => {
    let connectCalls = 0
    const SlowBootDHT = makeMockDhtClass({
      init (dht) {
        dht.bootstrapped = false
        dht.ready = () => new Promise(() => {}) // never resolves
      },
      connect (target) {
        connectCalls += 1
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        queueMicrotask(() => { if (!udx.destroyed) udx.emit('open') })
        return udx
      }
    })
    const h = makeHarness(SlowBootDHT, { hostOptions: { bootstrapWaitMs: 70 } })
    const t0 = Date.now()
    const r1 = await h.openStream(1, { gatewayId: '17dad515-cap', targetKey: 'c'.repeat(64), deviceSeed: seed, timeoutMs: 3000, keepalive: false })
    const elapsed1 = Date.now() - t0
    assert.equal(r1.op, 'opened')
    assert.equal(connectCalls, 1)
    assert.ok(elapsed1 >= 55 && elapsed1 < 500, `first dial must proceed once bootstrapWaitMs cap fires (took ${elapsed1}ms)`)

    const t1 = Date.now()
    const r2 = await h.openStream(2, { gatewayId: '17dad515-cap', targetKey: 'd'.repeat(64), deviceSeed: seed, timeoutMs: 3000, keepalive: false })
    const elapsed2 = Date.now() - t1
    assert.equal(r2.op, 'opened')
    assert.ok(elapsed2 < 40, `later dial after bootstrap cap must not wait again (took ${elapsed2}ms)`)

    const diag = await h.getFullDiagnostics()
    const ok1 = diag.events.find((e) => e.sid === 1 && e.event === 'dial_ok')
    const ok2 = diag.events.find((e) => e.sid === 2 && e.event === 'dial_ok')
    assert.ok(ok1 && typeof ok1.boot_wait_ms === 'number' && ok1.boot_wait_ms >= 55, `capped first dial must record boot_wait_ms (got ${JSON.stringify(ok1)})`)
    assert.equal(ok2?.boot_wait_ms, undefined)
    await h.host.shutdown()
  })

  await t.test('charges wait against dial deadline and ends early on RESET, close_gateway, and suspend', async () => {
    let resolveBoot = null
    let connectCalls = 0
    const StuckDHT = makeMockDhtClass({
      init (dht) {
        dht.bootstrapped = false
        dht.fullyBootstrapped = () => new Promise((r) => { resolveBoot = () => { dht.bootstrapped = true; r() } })
      },
      connect (target) {
        connectCalls += 1
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        queueMicrotask(() => { if (!udx.destroyed) udx.emit('open') })
        return udx
      }
    })

    // 1. Charged against dial deadline (timeoutMs 500 < bootstrapWaitMs 2500 -> times out at ~500ms, never connects).
    const hDeadline = makeHarness(StuckDHT, { hostOptions: { bootstrapWaitMs: 2500 } })
    const t0 = Date.now()
    const rTimeout = await hDeadline.openStream(1, { gatewayId: '17dad515-dl', targetKey: 'e'.repeat(64), deviceSeed: seed, timeoutMs: 500, keepalive: false })
    const elapsed = Date.now() - t0
    assert.equal(rTimeout.op, 'open_error')
    assert.equal(rTimeout.code, 'TIMEOUT')
    assert.ok(elapsed < 1200, `bootstrap wait must be charged against 500ms dial deadline (took ${elapsed}ms)`)
    assert.equal(connectCalls, 0, 'timed-out bootstrap wait must never invoke dht.connect()')
    const dlDiag = await hDeadline.getFullDiagnostics()
    const dlErr = dlDiag.events.find((e) => e.sid === 1 && e.event === 'dial_error')
    assert.equal(dlErr?.phase, 'bootstrap')
    assert.ok(typeof dlErr?.boot_wait_ms === 'number' && dlErr.boot_wait_ms >= 400)
    await hDeadline.host.shutdown()

    // 2. RESET cancel + close_gateway + suspend end bootstrap wait early without ever dialing.
    connectCalls = 0
    resolveBoot = null
    const hCancel = makeHarness(StuckDHT, { hostOptions: { bootstrapWaitMs: 2500 } })
    hCancel.sendToWorklet(encodeControl({
      op: 'open', proto: 1, req_id: 1, stream_id: 10, gateway_id: '17dad515-rst',
      target_key: '1'.repeat(64), device_seed: seed, timeout_ms: 5000
    }))
    hCancel.sendToWorklet(encodeControl({
      op: 'open', proto: 1, req_id: 2, stream_id: 11, gateway_id: '685e575a-cls',
      target_key: '2'.repeat(64), device_seed: seed, timeout_ms: 5000
    }))
    const pSusp = hCancel.openStream(12, { gatewayId: 'f7cabb28-sus', targetKey: '3'.repeat(64), deviceSeed: seed, timeoutMs: 5000, keepalive: false })
    await new Promise((r) => setTimeout(r, 30))
    assert.equal(connectCalls, 0)
    hCancel.sendToWorklet(encodeReset(10, 'cancelled'))
    hCancel.sendToWorklet(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: '685e575a-cls', reason: 'disconnect' }))
    const suspAck = hCancel.waitControl((m) => m.op === 'suspended' && m.req_id === 900)
    hCancel.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 900 }))
    const rSusp = await pSusp
    await suspAck
    assert.equal(rSusp.op, 'open_error')
    assert.equal(rSusp.code, 'SUSPENDED')
    assert.equal(hCancel.host.stats().streamCount, 0)
    // Late bootstrap resolution after cancel/close/suspend must NOT trigger any dial.
    resolveBoot()
    await new Promise((r) => setTimeout(r, 20))
    assert.equal(connectCalls, 0, 'cancelled/closed/suspended bootstrap waiters must never call dht.connect()')
    await hCancel.host.shutdown()
  })
})

test('Cold-start Fix 2 (cold single-flight + rc.3 exemption): N concurrent cold opens punch ONCE, leader cancel promotes follower, rc.3 waiters fan out in parallel after first open without route', async (t) => {
  const seed = 'a'.repeat(64)

  await t.test('4 concurrent cold opens to reusableSocket:true gateway perform exactly 1 punch and 0 REPLACED anchors', async () => {
    const targetKey = '7'.repeat(64)
    let releasePunch = null
    const mock = makeRouteMockDht({
      async onFreshPunch () {
        await new Promise((r) => { releasePunch = r })
      }
    })
    const h = makeHarness(mock.DHT)
    const opens = [1, 2, 3, 4].map((sid) =>
      h.openStream(sid, { gatewayId: '17dad515-cold', targetKey, deviceSeed: seed, keepalive: true })
    )
    await new Promise((r) => setTimeout(r, 30))
    assert.equal(mock.freshPunches, 1, '4 concurrent cold opens must produce exactly 1 fresh punch in flight')
    assert.equal(h.host.stats().singleFlightFollowerCount, 3, 'remaining 3 cold opens must join single-flight')
    assert.ok(releasePunch)
    releasePunch()
    const results = await Promise.all(opens)
    assert.ok(results.every((r) => r.op === 'opened'))
    await new Promise((r) => setTimeout(r, 25))
    assert.equal(mock.freshPunches, 1, 'followers must reuse route published by cold leader (total punches === 1)')
    const diag = await h.getFullDiagnostics()
    assert.equal(diag.events.filter((e) => e.event === 'single_flight_join').length, 3)
    assert.equal(diag.events.filter((e) => e.event === 'keepalive_close' && e.error_code === 'REPLACED').length, 0)
    await h.host.shutdown()
  })

  await t.test('cancelling cold leader promotes follower; remaining follower reuses promoted leader route', async () => {
    const targetKey = '8'.repeat(64)
    const releases = []
    const mock = makeRouteMockDht({
      async onFreshPunch () {
        await new Promise((r) => releases.push(r))
      }
    })
    const h = makeHarness(mock.DHT)
    h.sendToWorklet(encodeControl({
      op: 'open', proto: 1, req_id: 1, stream_id: 1, gateway_id: '17dad515-prom',
      target_key: targetKey, device_seed: seed, timeout_ms: 5000, keepalive: false
    }))
    const p2 = h.openStream(2, { gatewayId: '17dad515-prom', targetKey, deviceSeed: seed, keepalive: false })
    const p3 = h.openStream(3, { gatewayId: '17dad515-prom', targetKey, deviceSeed: seed, keepalive: false })
    await new Promise((r) => setTimeout(r, 25))
    assert.equal(mock.freshPunches, 1)
    assert.equal(h.host.stats().singleFlightFollowerCount, 2)
    h.sendToWorklet(encodeReset(1, 'leader_cancelled'))
    await new Promise((r) => setTimeout(r, 25))
    assert.equal(mock.freshPunches, 2, 'promoted follower 2 must take over')
    assert.equal(h.host.stats().singleFlightFollowerCount, 1, 'follower 3 must remain queued behind promoted leader 2')
    releases[releases.length - 1]()
    const [r2, r3] = await Promise.all([p2, p3])
    assert.equal(r2.op, 'opened')
    assert.equal(r3.op, 'opened')
    assert.equal(mock.freshPunches, 2, 'follower 3 must reuse route from promoted leader 2')
    await h.host.shutdown()
  })

  await t.test('rc.3 server (no route published): cold waiters dial concurrently after leader opens without route, and subsequent bursts never serialize', async () => {
    const targetKey = '9'.repeat(64)
    let concurrent = 0
    let maxConcurrent = 0
    let serverReusable = false
    const releases = []
    const mock = makeRouteMockDht({
      get serverReusable () { return serverReusable },
      async onFreshPunch () {
        concurrent += 1
        maxConcurrent = Math.max(maxConcurrent, concurrent)
        await new Promise((r) => releases.push(r))
        concurrent -= 1
      }
    })
    const h = makeHarness(mock.DHT)

    // Cold burst of 3 to unknown target: leader dials alone first while 2 & 3 wait.
    const cold = [1, 2, 3].map((sid) =>
      h.openStream(sid, { gatewayId: '17dad515-rc3', targetKey, deviceSeed: seed, keepalive: false })
    )
    await new Promise((r) => setTimeout(r, 25))
    assert.equal(mock.freshPunches, 1)
    assert.equal(h.host.stats().singleFlightFollowerCount, 2)

    // Leader opens WITHOUT publishing a route -> BOTH waiters 2 & 3 immediately fan out in parallel!
    releases.shift()()
    await new Promise((r) => setTimeout(r, 25))
    assert.equal(concurrent, 2, 'both rc.3 waiters must dial concurrently on their own once leader ends without a route')
    assert.equal(h.host.stats().singleFlightFollowerCount, 0)
    while (releases.length > 0) releases.shift()()
    assert.ok((await Promise.all(cold)).every((r) => r.op === 'opened'))

    // Subsequent burst of 3 to the same rc.3 target runs all 3 concurrently from the start (zero serialization!).
    maxConcurrent = 0
    const warm = [4, 5, 6].map((sid) =>
      h.openStream(sid, { gatewayId: '17dad515-rc3', targetKey, deviceSeed: seed, keepalive: false })
    )
    await new Promise((r) => setTimeout(r, 25))
    assert.equal(maxConcurrent, 3, 'subsequent rc.3 parallel dials must never serialize')
    assert.equal(h.host.stats().singleFlightFollowerCount, 0)
    while (releases.length > 0) releases.shift()()
    assert.ok((await Promise.all(warm)).every((r) => r.op === 'opened'))

    await h.host.shutdown()
  })
})

test('CS1 review regressions: stranded bootstrap waiters, failed cold-leader backoff/budget, suspend race, nonReusableTargets hygiene, rawReady short-circuit & mid-wait rejection/destroy', async (t) => {
  const seed = 'b'.repeat(64)

  // 1a. agy BLOCKER / codex MAJOR 1 (trigger 1): sync dht.bootstrapped = true before .then microtask drains earlier waiters FIFO.
  await t.test('CS1 #1a: second open after sync dht.bootstrapped=true drains earlier bootstrapWaiters FIFO without stranding', async () => {
    let dhtInst = null
    let resolveBoot = null
    const connectOrder = []
    const RaceDHT = makeMockDhtClass({
      init (dht) {
        dhtInst = dht
        dht.bootstrapped = false
        dht.fullyBootstrapped = () => new Promise((r) => { resolveBoot = r })
      },
      connect (target) {
        connectOrder.push(b4a.toString(target, 'hex')[0])
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        queueMicrotask(() => { if (!udx.destroyed) udx.emit('open') })
        return udx
      }
    })
    const h = makeHarness(RaceDHT, { hostOptions: { bootstrapWaitMs: 2500 } })
    const p1 = h.openStream(1, { gatewayId: '17dad515-r1a', targetKey: '1'.repeat(64), deviceSeed: seed, timeoutMs: 600, keepalive: false })
    assert.equal(connectOrder.length, 0, 'first open must wait for bootstrap')
    // Simulate dht-rpc setting bootstrapped = true synchronously and resolving ready BEFORE the .then microtask runs,
    // while a second open arrives in the same tick.
    dhtInst.bootstrapped = true
    resolveBoot()
    const p2 = h.openStream(2, { gatewayId: '17dad515-r1a', targetKey: '2'.repeat(64), deviceSeed: seed, timeoutMs: 600, keepalive: false })
    const t0 = Date.now()
    const [r1, r2] = await Promise.all([p1, p2])
    const elapsed = Date.now() - t0
    assert.equal(r1.op, 'opened', `earlier waiter must NOT be stranded until TIMEOUT (got ${JSON.stringify(r1)})`)
    assert.equal(r2.op, 'opened')
    assert.ok(elapsed < 300, `both opens must settle promptly (took ${elapsed}ms)`)
    assert.deepEqual(connectOrder, ['1', '2'], 'earlier bootstrap waiter must drain FIFO before second open')
    await h.host.shutdown()
  })

  // 1b. agy BLOCKER / codex MAJOR 1 (trigger 2): cap expiry before bootstrapTimer fires drains earlier waiters FIFO.
  await t.test('CS1 #1b: second open after bootstrapWaitMs cap expiry (before timer fires) drains earlier waiters FIFO', async () => {
    let fakeNow = 1_765_140_000_000
    const connectOrder = []
    const SlowCapDHT = makeMockDhtClass({
      init (dht) {
        dht.bootstrapped = false
        dht.fullyBootstrapped = () => new Promise(() => {})
      },
      connect (target) {
        connectOrder.push(b4a.toString(target, 'hex')[0])
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        queueMicrotask(() => { if (!udx.destroyed) udx.emit('open') })
        return udx
      }
    })
    const h = makeHarness(SlowCapDHT, { hostOptions: { bootstrapWaitMs: 100, now: () => fakeNow } })
    const p1 = h.openStream(1, { gatewayId: '17dad515-r1b', targetKey: '1'.repeat(64), deviceSeed: seed, timeoutMs: 600, keepalive: false })
    assert.equal(connectOrder.length, 0)
    // Advance clock past bootstrapWaitMs BEFORE real 100ms timer fires, then send open #2.
    fakeNow += 150
    const p2 = h.openStream(2, { gatewayId: '17dad515-r1b', targetKey: '2'.repeat(64), deviceSeed: seed, timeoutMs: 600, keepalive: false })
    const t0 = Date.now()
    const [r1, r2] = await Promise.all([p1, p2])
    const elapsed = Date.now() - t0
    assert.equal(r1.op, 'opened', `earlier waiter must drain when cap expires before timer fires (got ${JSON.stringify(r1)})`)
    assert.equal(r2.op, 'opened')
    assert.ok(elapsed < 300, `both opens must settle promptly (took ${elapsed}ms)`)
    assert.deepEqual(connectOrder, ['1', '2'], 'earlier waiter must dial FIFO before second open')
    const diag = await h.getFullDiagnostics()
    const ok1 = diag.events.find((e) => e.sid === 1 && e.event === 'dial_ok')
    const ok2 = diag.events.find((e) => e.sid === 2 && e.event === 'dial_ok')
    assert.equal(ok1?.boot_wait_ms, 150)
    assert.equal(ok2?.boot_wait_ms, undefined)
    await h.host.shutdown()
  })

  // 2a. codex MAJOR 2: failed cold leader with PEER_BUSY respects shared backoff and budget.
  await t.test('CS1 #2a: cold leader PEER_BUSY propagates retry_after_ms to low-budget followers (1 connect) and delays high-budget follower', async () => {
    const targetKey = '3'.repeat(64)
    // (i) Codex repro: 3 concurrent 500ms opens with 20s interval -> 1 connect, all 3 fail with PEER_BUSY + retry_after_ms=20250.
    let busyConnects = 0
    const BusyDHT = makeMockDhtClass({
      init (dht) { dht._randomPunchInterval = 20000; dht._randomPunches = 0; dht._lastRandomPunch = 0 },
      connect (target, opts) {
        busyConnects += 1
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        queueMicrotask(() => {
          if (udx.destroyed) return
          if (opts.holepunch) opts.holepunch(2, 2, [], [])
          udx.emit('error', Object.assign(new Error('Peer busy'), { code: 'PEER_BUSY' }))
        })
        return udx
      }
    })
    const hShort = makeHarness(BusyDHT, { hostOptions: { randomPunchIntervalMs: 20000 } })
    const t0 = Date.now()
    const shortRes = await Promise.all([1, 2, 3].map((sid) =>
      hShort.openStream(sid, { gatewayId: '17dad515-pb1', targetKey, deviceSeed: seed, timeoutMs: 500, keepalive: false })
    ))
    assert.ok(Date.now() - t0 < 300, 'all 3 low-budget opens must settle promptly without hang')
    assert.equal(busyConnects, 1, `PEER_BUSY cold leader must NOT let low-budget followers start extra connects (got ${busyConnects})`)
    for (const r of shortRes) {
      assert.equal(r.op, 'open_error')
      assert.equal(r.code, 'PEER_BUSY')
      assert.equal(r.retry_after_ms, 20250)
    }
    await hShort.host.shutdown()

    // (ii) Mixed deadlines: leader (500ms) fails PEER_BUSY (440ms backoff); long-budget followers (3000ms) wait for backoff before 1 retry, then reuse route.
    let attempt = 0
    const mock = makeRouteMockDht({
      async onFreshPunch (n, udx) {
        attempt = n
        if (n === 1) {
          udx.emit('error', Object.assign(new Error('Peer busy'), { code: 'PEER_BUSY' }))
          udx.destroy()
        }
      }
    })
    const hMixed = makeHarness(mock.DHT, { hostOptions: { randomPunchIntervalMs: 400 } })
    const p1 = hMixed.openStream(1, { gatewayId: '17dad515-pb2', targetKey, deviceSeed: seed, timeoutMs: 500, keepalive: false })
    const p2 = hMixed.openStream(2, { gatewayId: '17dad515-pb2', targetKey, deviceSeed: seed, timeoutMs: 3000, keepalive: false })
    const p3 = hMixed.openStream(3, { gatewayId: '17dad515-pb2', targetKey, deviceSeed: seed, timeoutMs: 3000, keepalive: false })
    const r1 = await p1
    assert.equal(r1.op, 'open_error')
    assert.equal(r1.code, 'PEER_BUSY')
    assert.equal(r1.retry_after_ms, 440)
    await new Promise((r) => setTimeout(r, 180))
    assert.equal(mock.freshPunches, 1, 'promoted follower must wait out PEER_BUSY backoff instead of punching immediately')
    const [r2, r3] = await Promise.all([p2, p3])
    assert.equal(r2.op, 'opened')
    assert.equal(r3.op, 'opened')
    assert.equal(attempt, 2)
    assert.equal(mock.freshPunches, 2, 'follower 3 must reuse route from backed-off follower 2 (total punches === 2)')
    await hMixed.host.shutdown()
  })

  // 2b. codex MAJOR 2 / claude MINOR 3: cold leader HOLEPUNCH_ABORTED respects cooldown/backoff & budget.
  await t.test('CS1 #2b: cold leader HOLEPUNCH_ABORTED bounds connects on cooldown/low budget and backs off eligible follower', async () => {
    const targetKey = '4'.repeat(64)
    // (i) Random-punch HOLEPUNCH_ABORTED during active cooldown -> 1 connect, all 3 fail with HOLEPUNCH_ABORTED + retry_after_ms.
    let abortConnects = 0
    const RandomAbortDHT = makeMockDhtClass({
      init (dht) { dht.randomized = true; dht._randomPunchInterval = 20000; dht._randomPunches = 0; dht._lastRandomPunch = Date.now() },
      connect (target, opts) {
        abortConnects += 1
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        queueMicrotask(() => {
          if (udx.destroyed) return
          if (opts.holepunch) opts.holepunch(3, 2, [], [])
          udx.emit('error', Object.assign(new Error('Client aborted holepunch'), { code: 'HOLEPUNCH_ABORTED' }))
        })
        return udx
      }
    })
    const hCd = makeHarness(RandomAbortDHT, { hostOptions: { randomPunchIntervalMs: 20000 } })
    const cdRes = await Promise.all([1, 2, 3].map((sid) =>
      hCd.openStream(sid, { gatewayId: '17dad515-ha1', targetKey, deviceSeed: seed, timeoutMs: 500, keepalive: false })
    ))
    assert.equal(abortConnects, 1, `random-punch HOLEPUNCH_ABORTED must not trigger follower connects (got ${abortConnects})`)
    for (const r of cdRes) {
      assert.equal(r.op, 'open_error')
      assert.equal(r.code, 'HOLEPUNCH_ABORTED')
      assert.ok(r.retry_after_ms >= 15000 && r.retry_after_ms <= 21000, `expected cooldown retry_after_ms, got ${r.retry_after_ms}`)
    }
    await hCd.host.shutdown()

    // (ii) Consistent HOLEPUNCH_ABORTED with mixed deadlines: leader (500ms) fails, follower (3000ms) waits 400ms backoff then opens.
    const mock = makeRouteMockDht({
      async onFreshPunch (n, udx) {
        if (n === 1) {
          udx.emit('error', Object.assign(new Error('transient abort'), { code: 'HOLEPUNCH_ABORTED' }))
          udx.destroy()
        }
      }
    })
    const hMix = makeHarness(mock.DHT, { hostOptions: { randomPunchIntervalMs: 400 } })
    const p1 = hMix.openStream(1, { gatewayId: '17dad515-ha2', targetKey, deviceSeed: seed, timeoutMs: 500, keepalive: false })
    const p2 = hMix.openStream(2, { gatewayId: '17dad515-ha2', targetKey, deviceSeed: seed, timeoutMs: 3000, keepalive: false })
    const p3 = hMix.openStream(3, { gatewayId: '17dad515-ha2', targetKey, deviceSeed: seed, timeoutMs: 3000, keepalive: false })
    const r1 = await p1
    assert.equal(r1.op, 'open_error')
    assert.equal(r1.code, 'HOLEPUNCH_ABORTED')
    assert.equal(r1.retry_after_ms, undefined)
    await new Promise((r) => setTimeout(r, 150))
    assert.equal(mock.freshPunches, 1, 'follower must wait out HOLEPUNCH_ABORTED backoff instead of immediately punching')
    const [r2, r3] = await Promise.all([p2, p3])
    assert.equal(r2.op, 'opened')
    assert.equal(r3.op, 'opened')
    assert.equal(mock.freshPunches, 2)
    await hMix.host.shutdown()
  })

  // 2c. claude MINOR 2/3 & agy MAJOR 1: cold leader TIMEOUT (same-burst & mixed-deadline) and non-retryable PEER_NOT_FOUND.
  await t.test('CS1 #2c: cold leader TIMEOUT skips low-budget cascade (1 connect), delays long-budget follower, and propagates PEER_NOT_FOUND', async () => {
    const targetKey = '5'.repeat(64)
    // (i) Same-burst 500ms TIMEOUT -> exactly 1 connect, all 3 fail with TIMEOUT promptly.
    let timeoutConnects = 0
    const HangDHT = makeMockDhtClass({
      connect (target) {
        timeoutConnects += 1
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        return udx // never opens or errors
      }
    })
    const hTo = makeHarness(HangDHT, { hostOptions: { randomPunchIntervalMs: 200 } })
    const t0 = Date.now()
    const toRes = await Promise.all([1, 2, 3].map((sid) =>
      hTo.openStream(sid, { gatewayId: '17dad515-to1', targetKey, deviceSeed: seed, timeoutMs: 500, keepalive: false })
    ))
    assert.ok(Date.now() - t0 < 1000, 'all 3 same-burst TIMEOUT opens must settle without hang')
    assert.equal(timeoutConnects, 1, `same-burst TIMEOUT must not cascade connects to low-budget followers (got ${timeoutConnects})`)
    for (const r of toRes) { assert.equal(r.op, 'open_error'); assert.equal(r.code, 'TIMEOUT') }
    await hTo.host.shutdown()

    // (ii) Mixed-deadline TIMEOUT: leader (500ms) hangs -> times out -> follower (3000ms) waits backoff then opens, follower 3 reuses.
    const mockTo = makeRouteMockDht({
      async onFreshPunch (n) {
        if (n === 1) await new Promise(() => {}) // leader hangs until openTimer TIMEOUT
      }
    })
    const hToMix = makeHarness(mockTo.DHT, { hostOptions: { randomPunchIntervalMs: 250 } })
    const pm1 = hToMix.openStream(1, { gatewayId: '17dad515-to2', targetKey, deviceSeed: seed, timeoutMs: 500, keepalive: false })
    const pm2 = hToMix.openStream(2, { gatewayId: '17dad515-to2', targetKey, deviceSeed: seed, timeoutMs: 3000, keepalive: false })
    const pm3 = hToMix.openStream(3, { gatewayId: '17dad515-to2', targetKey, deviceSeed: seed, timeoutMs: 3000, keepalive: false })
    const rm1 = await pm1
    assert.equal(rm1.op, 'open_error')
    assert.equal(rm1.code, 'TIMEOUT')
    await new Promise((r) => setTimeout(r, 80))
    assert.equal(mockTo.freshPunches, 1, 'long-budget follower after leader TIMEOUT must not immediately start a fresh punch')
    const [rm2, rm3] = await Promise.all([pm2, pm3])
    assert.equal(rm2.op, 'opened')
    assert.equal(rm3.op, 'opened')
    assert.equal(mockTo.freshPunches, 2)
    await hToMix.host.shutdown()

    // (iii) Non-retryable PEER_NOT_FOUND: 3 concurrent 5000ms opens -> 1 connect, all 3 fail immediately with PEER_NOT_FOUND.
    let pnfConnects = 0
    const PnfDHT = makeMockDhtClass({
      connect (target) {
        pnfConnects += 1
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        queueMicrotask(() => { if (!udx.destroyed) udx.emit('error', Object.assign(new Error('Peer not found'), { code: 'PEER_NOT_FOUND' })) })
        return udx
      }
    })
    const hPnf = makeHarness(PnfDHT)
    const tPnf = Date.now()
    const pnfRes = await Promise.all([1, 2, 3].map((sid) =>
      hPnf.openStream(sid, { gatewayId: '17dad515-pnf', targetKey, deviceSeed: seed, timeoutMs: 5000, keepalive: false })
    ))
    assert.ok(Date.now() - tPnf < 300)
    assert.equal(pnfConnects, 1, `non-retryable PEER_NOT_FOUND must propagate without retrying followers (got ${pnfConnects})`)
    for (const r of pnfRes) { assert.equal(r.op, 'open_error'); assert.equal(r.code, 'PEER_NOT_FOUND') }
    await hPnf.host.shutdown()
  })

  // 3. claude MINOR 1 / agy MINOR 4: overlapping resume -> suspend -> resume race during finishBootstrapWait must not strand waiters.
  await t.test('CS1 #3: finishBootstrapWait during transient desiredSuspended (resume -> suspend -> resume) fails waiters with SUSPENDED instead of stranding', async () => {
    let resolveBoot = null
    let releaseResume = null
    let connectCalls = 0
    const SuspRaceDHT = makeMockDhtClass({
      init (dht) {
        dht.bootstrapped = false
        dht.fullyBootstrapped = () => new Promise((r) => { resolveBoot = () => { dht.bootstrapped = true; r() } })
        let resumeCalls = 0
        dht.resume = () => (++resumeCalls === 1 ? new Promise((r) => { releaseResume = r }) : Promise.resolve())
      },
      connect (target) {
        connectCalls += 1
        const udx = makeFakeUdx()
        udx.remotePublicKey = b4a.from(target)
        queueMicrotask(() => { if (!udx.destroyed) udx.emit('open') })
        return udx
      }
    })
    const h = makeHarness(SuspRaceDHT, { hostOptions: { bootstrapWaitMs: 2500 } })
    // Create DHT and park stream 1 in bootstrapWaiters.
    const p1 = h.openStream(1, { gatewayId: '17dad515-sr', targetKey: '6'.repeat(64), deviceSeed: seed, timeoutMs: 2000, keepalive: false })
    assert.equal(connectCalls, 0)
    // Start a resume that pauses mid-await in lifecycleLoop (suspended=false, desiredSuspended=false).
    h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 801 }))
    await new Promise((r) => setTimeout(r, 15))
    assert.ok(releaseResume, 'dht.resume() must be in flight')
    // Queue a suspend behind the in-flight resume -> desiredSuspended=true!
    h.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 802 }))
    // Bootstrap finishes while desiredSuspended=true.
    resolveBoot()
    await new Promise((r) => setTimeout(r, 15))
    // Supersede the queued suspend with another resume BEFORE dht.resume() resolves so failPendingDialsForSuspend never runs!
    const resAck = h.waitControl((m) => m.op === 'resumed' && m.req_id === 803)
    h.sendToWorklet(encodeControl({ op: 'resume', proto: 1, req_id: 803 }))
    releaseResume()
    await resAck
    // Stream 1 MUST have failed promptly with SUSPENDED (NOT stranded until 2000ms TIMEOUT)!
    const t0 = Date.now()
    const r1 = await p1
    assert.ok(Date.now() - t0 < 400, `bootstrap waiter must not be stranded until TIMEOUT after transient suspend race (took ${Date.now() - t0}ms)`)
    assert.equal(r1.op, 'open_error')
    assert.equal(r1.code, 'SUSPENDED')
    assert.equal(connectCalls, 0)
    await h.host.shutdown()
  })

  // 4. codex MINOR / agy MINOR 3 / agy MAJOR 3: nonReusableTargets pruned on close_gateway, guarded in udx open microtask, and cleared on later route publish.
  await t.test('CS1 #4: nonReusableTargets is pruned on close_gateway, cleared on later route publish, and guarded against post-suspend/shutdown writes', async () => {
    const targetKey = '7'.repeat(64)
    let serverReusable = false
    const releases = []
    const mock = makeRouteMockDht({
      get serverReusable () { return serverReusable },
      async onFreshPunch () {
        if (releases.hold) await new Promise((r) => releases.push(r))
      }
    })
    const h = makeHarness(mock.DHT)

    // (a) Connect to rc.3 -> marked non-reusable -> close_gateway prunes it -> enable reuse -> 3 concurrent opens single-flight into 1 punch!
    assert.equal((await h.openStream(1, { gatewayId: '17dad515-cg', targetKey, deviceSeed: seed, keepalive: false })).op, 'opened')
    await new Promise((r) => setTimeout(r, 15))
    assert.equal(h.host.stats().nonReusableTargetCount, 1)
    h.sendToWorklet(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: '17dad515-cg', reason: 'disconnect' }))
    assert.equal(h.host.stats().nonReusableTargetCount, 0, 'close_gateway must prune target from nonReusableTargets')

    serverReusable = true
    releases.hold = true
    const beforePunches = mock.freshPunches
    const opens = [2, 3, 4].map((sid) => h.openStream(sid, { gatewayId: '17dad515-cg', targetKey, deviceSeed: seed, keepalive: false }))
    await new Promise((r) => setTimeout(r, 20))
    assert.equal(mock.freshPunches - beforePunches, 1, 'reopening upgraded server after close_gateway must single-flight into 1 punch')
    releases.hold = false
    while (releases.length > 0) releases.shift()()
    assert.ok((await Promise.all(opens)).every((r) => r.op === 'opened'))

    // (b) Later route publish WITHOUT close_gateway clears nonReusableTargets (self-healing upgrade).
    const tk2 = '8'.repeat(64)
    serverReusable = false
    assert.equal((await h.openStream(5, { gatewayId: '685e575a-sh', targetKey: tk2, deviceSeed: seed, keepalive: false })).op, 'opened')
    await new Promise((r) => setTimeout(r, 15))
    assert.equal(h.host.stats().nonReusableTargetCount, 1)
    serverReusable = true
    assert.equal((await h.openStream(6, { gatewayId: '685e575a-sh', targetKey: tk2, deviceSeed: seed, keepalive: false })).op, 'opened')
    await new Promise((r) => setTimeout(r, 15))
    assert.equal(h.host.stats().nonReusableTargetCount, 0, 'later route publish must clear nonReusableTargets entry')
    // Evict cached route and confirm next concurrent burst single-flights into 1 punch.
    mock.routesMap.delete(tk2)
    releases.hold = true
    const beforeUpgrade = mock.freshPunches
    const opens2 = [7, 8, 9].map((sid) => h.openStream(sid, { gatewayId: '685e575a-sh', targetKey: tk2, deviceSeed: seed, keepalive: false }))
    await new Promise((r) => setTimeout(r, 20))
    assert.equal(mock.freshPunches - beforeUpgrade, 1, 'upgraded server after route publish must resume single-flight')
    releases.hold = false
    while (releases.length > 0) releases.shift()()
    assert.ok((await Promise.all(opens2)).every((r) => r.op === 'opened'))
    await h.host.shutdown()

    // (c) Post-suspend and post-shutdown guard in udx.once('open') microtask (agy MINOR 3).
    for (const mode of ['suspend', 'shutdown']) {
      let openUdx = null
      const GuardDHT = makeMockDhtClass({
        init (dht) { dht.bootstrapped = true },
        connect (target) {
          const udx = makeFakeUdx()
          udx.remotePublicKey = b4a.from(target)
          openUdx = udx
          return udx
        }
      })
      const hg = makeHarness(GuardDHT)
      const p = hg.openStream(1, { gatewayId: 'f7cabb28-gd', targetKey: '9'.repeat(64), deviceSeed: seed, keepalive: false })
      assert.ok(openUdx)
      // Emit 'open' synchronously, then immediately suspend or shutdown BEFORE the udx open microtask executes!
      openUdx.emit('open')
      if (mode === 'suspend') {
        const suspAck = hg.waitControl((m) => m.op === 'suspended' && m.req_id === 950)
        hg.sendToWorklet(encodeControl({ op: 'suspend', proto: 1, req_id: 950 }))
        await suspAck
      } else {
        await hg.host.shutdown()
      }
      await new Promise((r) => setTimeout(r, 20))
      assert.equal(hg.host.stats().nonReusableTargetCount, 0, `udx open microtask must NOT populate nonReusableTargets after ${mode} (agy MINOR 3)`)
      await p.catch(() => {})
      await hg.host.shutdown()
    }
  })

  // 5 & 6. agy MINOR 2 / agy MAJOR 2: short-circuit rawReady when bootstrapped===true; ready rejection & DHT destroy mid-wait cause no hang and no unhandledRejection.
  await t.test('CS1 #5/#6: short-circuits rawReady when bootstrapped=true, and ready rejection or shutdown mid-wait causes no hang and no unhandledRejection', async () => {
    const unhandled = []
    const onUnhandled = (err) => unhandled.push(err)
    process.on('unhandledRejection', onUnhandled)
    try {
      // (a) dht.bootstrapped === true -> must NOT invoke fullyBootstrapped()/ready().
      let readyCalled = 0
      const AlreadyBootDHT = makeMockDhtClass({
        init (dht) {
          dht.bootstrapped = true
          dht.fullyBootstrapped = () => { readyCalled += 1; return Promise.reject(new Error('should not be called')) }
        },
        connect (target) {
          const udx = makeFakeUdx()
          udx.remotePublicKey = b4a.from(target)
          queueMicrotask(() => { if (!udx.destroyed) udx.emit('open') })
          return udx
        }
      })
      const hBoot = makeHarness(AlreadyBootDHT, { hostOptions: { bootstrapWaitMs: 2500 } })
      assert.equal((await hBoot.openStream(1, { gatewayId: '17dad515-ab', targetKey: 'a'.repeat(64), deviceSeed: seed, keepalive: false })).op, 'opened')
      await new Promise((r) => setTimeout(r, 15))
      assert.equal(readyCalled, 0, 'must short-circuit rawReady when dht.bootstrapped === true')
      await hBoot.host.shutdown()

      // (b) fullyBootstrapped() rejects mid-wait -> waiter proceeds immediately without hanging for 2500ms cap, 0 unhandledRejection.
      let rejectBoot = null
      let connects = 0
      const RejectBootDHT = makeMockDhtClass({
        init (dht) {
          dht.bootstrapped = false
          dht.fullyBootstrapped = () => new Promise((_, rej) => { rejectBoot = rej })
        },
        connect (target) {
          connects += 1
          const udx = makeFakeUdx()
          udx.remotePublicKey = b4a.from(target)
          queueMicrotask(() => { if (!udx.destroyed) udx.emit('open') })
          return udx
        }
      })
      const hRej = makeHarness(RejectBootDHT, { hostOptions: { bootstrapWaitMs: 2500 } })
      const t0 = Date.now()
      const pRej = hRej.openStream(1, { gatewayId: '17dad515-rj', targetKey: 'b'.repeat(64), deviceSeed: seed, timeoutMs: 3000, keepalive: false })
      await new Promise((r) => setTimeout(r, 20))
      assert.equal(connects, 0)
      rejectBoot(new Error('bootstrap failed'))
      const rRej = await pRej
      assert.equal(rRej.op, 'opened')
      assert.ok(Date.now() - t0 < 400, 'rejected bootstrap promise must release waiter promptly without waiting 2500ms cap')
      assert.equal(connects, 1)
      await hRej.host.shutdown()

      // (c) host.shutdown() destroys DHT (rejecting ready promise) mid-wait -> 0 connects, 0 streams, 0 unhandledRejection.
      let rejectOnDestroy = null
      let destroyConnects = 0
      const DestroyWaitDHT = makeMockDhtClass({
        init (dht) {
          dht.bootstrapped = false
          dht.fullyBootstrapped = () => new Promise((_, rej) => { rejectOnDestroy = rej })
          dht.destroy = async () => { if (rejectOnDestroy) rejectOnDestroy(new Error('DHT destroyed')) }
        },
        connect (target) {
          destroyConnects += 1
          const udx = makeFakeUdx()
          udx.remotePublicKey = b4a.from(target)
          return udx
        }
      })
      const hDes = makeHarness(DestroyWaitDHT, { hostOptions: { bootstrapWaitMs: 2500 } })
      hDes.sendToWorklet(encodeControl({
        op: 'open', proto: 1, req_id: 1, stream_id: 1, gateway_id: '17dad515-ds',
        target_key: 'c'.repeat(64), device_seed: seed, timeout_ms: 5000
      }))
      await new Promise((r) => setTimeout(r, 20))
      await hDes.host.shutdown()
      await new Promise((r) => setTimeout(r, 20))
      assert.equal(destroyConnects, 0, 'destroyed DHT mid-wait must never invoke dht.connect()')
      assert.equal(hDes.host.stats().streamCount, 0)
      assert.equal(unhandled.length, 0, `expected 0 unhandledRejections, got ${unhandled.map((e) => e?.message)}`)
    } finally {
      process.off('unhandledRejection', onUnhandled)
    }
  })
})

test('CS2: close_gateway between the open event and its completion microtask keeps nonReusableTargets pruned', async (t) => {
  let udx
  const D = makeMockDhtClass({
    init (dht) { dht.bootstrapped = true },
    connect (target) { udx = makeFakeUdx(); udx.remotePublicKey = b4a.from(target); return udx }
  })
  const h = makeHarness(D)
  t.after(() => h.host.shutdown())
  const gatewayId = 'aabbccdd-microtask'
  const p = h.openStream(2001, { gatewayId, targetKey: 'e'.repeat(64), keepalive: false })
  udx.emit('open')
  h.sendToWorklet(encodeControl({ op: 'close_gateway', proto: 1, gateway_id: gatewayId }))
  assert.equal(h.host.stats().nonReusableTargetCount, 0)
  await p
  await new Promise(r => setImmediate(r))
  assert.equal(h.host.stats().streamCount, 0)
  assert.equal(h.host.stats().nonReusableTargetCount, 0, 'closed gateway must remain pruned after deferred completion')
})
