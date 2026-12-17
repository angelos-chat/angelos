// Shared HyperDHT P2P worklet engine (N2, N3, N9).
// Runs inside Bare Kit (`Bare.IPC`) and inside Node tests (in-memory Duplex IPC).
//
// Invariants:
// - One HyperDHT instance per distinct bootstrap list (explicit list NEVER falls back to public nodes).
// - Each gateway's device keypair is passed explicitly on EVERY `dht.connect()` with `pool: null`
//   and `reusableSocket` enabled whenever the cached route is not a non-pooled `dht.socket` route
//   (avoiding the upstream `hyperdht@6.37.0` `retryRoute` unhandled-rejection bug). N2 identity
//   separation holds: every connect performs its own Noise handshake authenticated by the server.
// - Route metadata lives directly on `_socketPool.routes._routes` entries (single source of truth).
// - Single-flight establishment coordinates both cold fresh dials and reuse-failure recovery
//   (`wrappedPeerHandshake`), fenced by route generation. Targets confirmed without reusableSocket
//   (e.g. rc.3 servers) are exempted once a fresh dial opens without publishing a route so parallel
//   dials never serialize forever.
// - Random-punch cooldown and focused-gateway priority apply only to attempts needing random punching.
// - Strict per-stream 256 KiB flow-control window (64 KiB max frame, 64 KiB refill), global 8 MiB
//   worklet buffer cap across BOTH directions, pausing UDX on credit exhaustion or IPC backpressure.
// - Serialized suspend/resume lifecycle transitions converging to the latest desired state.
// - Never logs or echoes device seeds or invite secrets.

'use strict'

const b4a = require('b4a')
const {
  DEFAULT_BOOTSTRAP,
  FrameDecoder,
  FrameType,
  GLOBAL_WORKLET_BUFFER_CAP,
  INITIAL_STREAM_WINDOW,
  IPC_PROTOCOL_VERSION,
  KEEPALIVE_HTTP_REQUEST,
  MAX_FRAME_PAYLOAD,
  WINDOW_REFILL_THRESHOLD,
  classifyDialError,
  createKeepaliveResponseParser,
  encodeControl,
  encodeEof,
  encodeFrame,
  encodeReset,
  encodeWindowUpdate,
  extractDiagnosticErrorCode,
  firewallLabel,
  gatewayIdPrefix,
  isHex64,
  isPunchRetryableCode,
  parseBootstrapNode,
  readU32BE,
  sanitiseDiagCode,
  sanitiseDiagToken,
  sanitiseErrorMessage,
  validateBootstrapList
} = require('./protocol.cjs')

const MAX_CONCURRENT_STREAMS = 128
const DEFAULT_RANDOM_PUNCH_INTERVAL_MS = 20000
const DEFAULT_MIN_RETRY_BUDGET_MS = 10000
// Matches `hyperdht@6.37.0` `lib/constants.js` `FIREWALL.RANDOM`.
const FIREWALL_RANDOM = 3
const MAX_DIAGNOSTIC_EVENTS = 1000
const SINGLE_GATEWAY_DIAGNOSTIC_LIMIT = 100
const DIAGNOSTICS_PAGE_MAX_BYTES = 48 * 1024
const MAX_TARGET_GATEWAYS = 64
const DEFAULT_KEEPALIVE_OPEN_TIMEOUT_MS = 15000
// ≈ 2 × the server's 15 s heartbeat interval + 5 s jitter.
const DEFAULT_KEEPALIVE_HEARTBEAT_TIMEOUT_MS = 35000
const WATCHDOG_FREEZE_OVERDUE_MS = 5000
const DEFAULT_FOCUSED_YIELD_MS = 5000
const KEEPALIVE_GRACEFUL_CLOSE_MS = 1000
const MAX_ROUTE_RESTARTS = 3
const DEFAULT_BOOTSTRAP_WAIT_MS = 2500
const KEEPALIVE_REQUEST_BYTES = b4a.from(KEEPALIVE_HTTP_REQUEST, 'ascii')

// Diagnostic-only clock for the export's `+mono_ms` column (timers don't use it).
// Uses a real monotonic clock when the runtime has one (Node); under Bare it
// accumulates only forward wall-clock steps, so it never goes backwards and
// needs no native addon.
function createMonotonicWallClock (wallNow = () => Date.now()) {
  let prev = wallNow()
  let mono = 0
  return () => {
    const cur = wallNow()
    const delta = cur - prev
    prev = cur
    if (delta > 0) mono += delta
    return mono
  }
}

function resolveDefaultMonoNow ({
  perf = typeof globalThis.performance !== 'undefined' ? globalThis.performance : null,
  proc = typeof process !== 'undefined' ? process : null,
  wallNow = () => Date.now()
} = {}) {
  if (typeof perf?.now === 'function') return () => perf.now()
  if (proc && typeof proc.hrtime?.bigint === 'function') return () => Number(proc.hrtime.bigint() / 1000000n)
  return createMonotonicWallClock(wallNow)
}

function createWorkletHost ({
  ipc,
  DHT,
  createDhtOptions = null,
  onFatal = null,
  allowNativeLifecycleControl = false,
  now = () => Date.now(),
  monoNow = null,
  randomPunchIntervalMs = DEFAULT_RANDOM_PUNCH_INTERVAL_MS,
  keepaliveOpenTimeoutMs = DEFAULT_KEEPALIVE_OPEN_TIMEOUT_MS,
  keepaliveHeartbeatTimeoutMs = DEFAULT_KEEPALIVE_HEARTBEAT_TIMEOUT_MS,
  focusedYieldMs = DEFAULT_FOCUSED_YIELD_MS,
  bootstrapWaitMs = DEFAULT_BOOTSTRAP_WAIT_MS
}) {
  const decoder = new FrameDecoder()
  const dhtPool = new Map() // Map<canonicalKey, DhtEntry>
  const streams = new Map() // Map<streamId, StreamEntry>
  const anchors = new Map() // Map<gatewayId, GatewayAnchor>
  const pendingAnchors = new Map() // Map<gatewayId, { cancelled: boolean, keyPair: object }>
  const unsupportedKeepalive = new Map() // Map<gatewayId, targetKeyHex>
  const diagnosticEvents = []
  const readMonoNow = typeof monoNow === 'function' ? monoNow : resolveDefaultMonoNow()
  const hostStartedMono = readMonoNow()
  let nextDhtGen = 0
  let nextRouteGen = 0
  let nextDiagSeq = 0
  let droppedDiagnosticEvents = 0

  let globalBufferedBytes = 0
  let ipcBackpressured = false
  let suspended = false
  let desiredSuspended = false
  let lifecycleDirty = false
  let lifecycleLoop = null
  let pendingIpc = null // { targetSuspended: boolean, reqId: number | null, reason: string | null }
  let closed = false
  let shutdownPromise = null

  function writeIpc (frame) {
    if (closed) return false
    try {
      const ok = ipc.write(frame)
      if (!ok) ipcBackpressured = true
      return ok
    } catch {
      return false
    }
  }

  function sendControl (obj) {
    writeIpc(encodeControl(obj))
  }

  function bootstrapKey (explicitList) {
    return (!explicitList || explicitList.length === 0) ? 'default' : ('explicit:' + explicitList.join(','))
  }

  function getOrCreateDht (explicitList) {
    const key = bootstrapKey(explicitList)
    const existing = dhtPool.get(key)
    if (existing && !existing.destroyed) return existing
    const bootstrap = (explicitList ? [...explicitList] : [...DEFAULT_BOOTSTRAP]).map(parseBootstrapNode)
    const baseOpts = { bootstrap }
    const opts = createDhtOptions ? createDhtOptions(baseOpts) : baseOpts
    const dht = new DHT(opts)
    const rawReady = dht.bootstrapped === true ? null
      : (typeof dht.fullyBootstrapped === 'function' ? dht.fullyBootstrapped() : (typeof dht.ready === 'function' ? dht.ready() : null))
    const hasPendingReady = Boolean(rawReady && typeof rawReady.then === 'function')
    const entry = {
      key,
      dht,
      dhtGen: ++nextDhtGen,
      bootstrap,
      destroyed: false,
      createdAt: now(),
      bootstrapDone: !hasPendingReady,
      bootstrapTimer: null,
      bootstrapWaiters: [],
      randomPunchInFlight: null,
      dialQueue: [],
      cooldownTimer: null,
      focusedGatewayId: null,
      establishments: new Map(), // Map<targetKeyHex, Establishment>
      targetGateways: new Map(), // Map<targetKeyHex, gatewayId> (bounded, pruned on close_gateway)
      targetHashToKey: new Map(), // Map<targetHashHex, targetKeyHex>
      nonReusableTargets: new Set(), // Set<targetKeyHex> targets confirmed without reusableSocket (rc.3)
      sessionToCaller: new WeakMap(), // WeakMap<Session, { entry?, anchor?, isAnchor }>
      rawStreamToCaller: new WeakMap(), // WeakMap<RawStream, { entry?, anchor?, isAnchor }>
      _dialingCaller: null,
      _reuseProbeRetries: null
    }
    if (hasPendingReady) rawReady.then(() => finishBootstrapWait(entry), () => finishBootstrapWait(entry))
    installDhtRouteHooks(entry)
    dhtPool.set(key, entry)
    return entry
  }

  function clearDhtBootstrapTimer (dhtEntry) {
    if (dhtEntry?.bootstrapTimer) { clearTimeout(dhtEntry.bootstrapTimer); dhtEntry.bootstrapTimer = null }
  }

  function finishBootstrapWait (dhtEntry) {
    if (!dhtEntry || dhtEntry.bootstrapDone) return
    dhtEntry.bootstrapDone = true
    clearDhtBootstrapTimer(dhtEntry)
    for (const w of dhtEntry.bootstrapWaiters.splice(0)) {
      if (closed || dhtEntry.destroyed) return
      if (w.closed || w.opened) continue
      if (suspended || desiredSuspended) { failOpenEntry(w, 'SUSPENDED', 'P2P runtime is suspended'); continue }
      w.bootWaitMs = Math.max(0, Math.round(now() - w.startedAt))
      startConnectAttempt(w)
    }
  }

  function clearDhtCooldownTimer (dhtEntry) {
    if (dhtEntry && dhtEntry.cooldownTimer) {
      clearTimeout(dhtEntry.cooldownTimer)
      dhtEntry.cooldownTimer = null
    }
  }

  function releaseRandomPunch (dhtEntry, entry) {
    if (dhtEntry && dhtEntry.randomPunchInFlight === entry) {
      dhtEntry.randomPunchInFlight = null
      return true
    }
    return false
  }

  const sameAddress = (a, b) => (!a && !b) || Boolean(a && b && a.host === b.host && a.port === b.port)
  const getRoutesMap = (dht) => (dht?._socketPool?.routes?._routes instanceof Map ? dht._socketPool.routes._routes : null)

  function setBoundedMap (map, key, val, limit) {
    if (map.has(key)) map.delete(key)
    else if (map.size >= limit) { const k = map.keys().next().value; if (k !== undefined) map.delete(k) }
    map.set(key, val)
  }

  function addBoundedSet (set, key, limit) {
    if (set.has(key)) set.delete(key)
    else if (set.size >= limit) { const k = set.values().next().value; if (k !== undefined) set.delete(k) }
    set.add(key)
  }

  function rememberTargetHash (dhtEntry, targetBuf, targetKeyHex) {
    if (!dhtEntry || !targetBuf || !targetKeyHex) return
    let hashHex = targetKeyHex
    if (typeof DHT.hash === 'function') { try { hashHex = b4a.toString(DHT.hash(targetBuf), 'hex') } catch {} }
    setBoundedMap(dhtEntry.targetHashToKey, hashHex, targetKeyHex, 256)
  }

  function ensureRouteMeta (dhtEntry, targetKeyHex, route, gatewayId = '') {
    if (!route) return null
    if (typeof route._hermesRouteGen !== 'number') {
      route._hermesRouteGen = ++nextRouteGen
      route._hermesStale = false
      route._hermesStaleReason = null
    }
    if (!route._hermesGw) route._hermesGw = gatewayId || dhtEntry?.targetGateways.get(targetKeyHex) || ''
    return route
  }

  function isEntryFocused (dhtEntry, entry) {
    if (!entry) return false
    if (entry.gatewayId && entry.gatewayId.startsWith('invite:')) return entry.focused
    if (dhtEntry && dhtEntry.focusedGatewayId && entry.gatewayId) return entry.gatewayId === dhtEntry.focusedGatewayId
    return Boolean(entry.focused || (entry.establishment && entry.establishment.focused))
  }

  function findFocusedContender (dhtEntry, excludeEntry, excludedSet = null) {
    const t = now()
    for (const other of streams.values()) {
      if (other === excludeEntry || other.closed || other.opened || other.dhtEntry !== dhtEntry ||
        !isEntryFocused(dhtEntry, other) || (excludedSet && excludedSet.has(other))) continue
      if (dhtEntry.randomPunchInFlight === other || (other.waitForPunchCooldown && dhtEntry.dialQueue.includes(other)) || t - other.attemptStartedAt < focusedYieldMs) {
        return other
      }
    }
    return null
  }

  function getFocusedYieldUntilAt (dhtEntry, contender) {
    let until = contender.attemptStartedAt + focusedYieldMs
    if (contender.waitForPunchCooldown && dhtEntry.dialQueue.includes(contender) && contender.retryAt > until) {
      until = contender.retryAt
    }
    return until
  }

  function unreuseSocket (dht, socket) {
    if (!socket || socket === dht?.socket) return
    const pool = dht?._socketPool
    try {
      pool?.setReusable?.(socket, false)
      const ref = pool?.lookup?.(socket)
      if (ref && !ref._closed && ref.free && ref.socket?.idle && typeof ref.active === 'function' && typeof ref.inactive === 'function') {
        ref.active()
        ref.inactive()
      }
    } catch {}
  }

  function evictRoute (dhtEntry, targetKeyHex, expectedRouteGen, expectedSocket, reason, gatewayId = '', { closeMatchingAnchors = true, errorCode = null, keepSocket = null } = {}) {
    if (!dhtEntry || !targetKeyHex) return false
    const dht = dhtEntry.dht
    const map = getRoutesMap(dht)
    let cur = null
    try { cur = map ? (map.get(targetKeyHex) || null) : getCachedRoute(dht, b4a.from(targetKeyHex, 'hex')) } catch {}
    if (!cur) {
      if (expectedSocket && expectedSocket !== keepSocket) unreuseSocket(dht, expectedSocket)
      return false
    }
    if (expectedRouteGen !== null && typeof cur._hermesRouteGen === 'number' && cur._hermesRouteGen !== expectedRouteGen) return false
    if (expectedRouteGen === null && expectedSocket && cur.socket !== expectedSocket) return false
    const removedGen = typeof cur._hermesRouteGen === 'number' ? cur._hermesRouteGen : expectedRouteGen
    const oldSocket = cur.socket || expectedSocket || null
    const removedGw = gatewayId || cur._hermesGw || dhtEntry.targetGateways.get(targetKeyHex) || ''
    try { cur._hermesMarkEvicted?.() } catch {}
    try { cur.gc?.() } catch {}
    if (map && map.get(targetKeyHex) === cur) map.delete(targetKeyHex)
    if (oldSocket && oldSocket !== keepSocket) unreuseSocket(dht, oldSocket)
    if (reason) {
      recordDiagnostic(removedGw, dhtEntry, 'route_evict', 'route', errorCode, null, 0, { routeGen: removedGen, reason: sanitiseDiagToken(reason) })
      if (closeMatchingAnchors) {
        for (const anchor of [...anchors.values()]) {
          if (anchor.closed || anchor.dhtEntry !== dhtEntry || anchor.targetKeyHex !== targetKeyHex) continue
          const hit = removedGen !== null && anchor.routeGen !== null ? anchor.routeGen === removedGen : (oldSocket && anchor.routeSocket === oldSocket)
          if (hit) closeAnchor(anchor, { recordClose: anchor.opened, closeCode: errorCode || 'ROUTE_EVICTED', graceful: false, keepKeyPair: false })
        }
      }
    }
    return true
  }

  function markRoutesStale (reason, gatewayId = null) {
    const safeReason = sanitiseDiagToken(reason) || 'stale'
    for (const dhtEntry of dhtPool.values()) {
      const map = !dhtEntry.destroyed ? getRoutesMap(dhtEntry.dht) : null
      if (!map) continue
      for (const [keyHex, route] of map.entries()) {
        if (!route) continue
        ensureRouteMeta(dhtEntry, keyHex, route)
        if (gatewayId && (route._hermesGw || dhtEntry.targetGateways.get(keyHex)) !== gatewayId) continue
        route._hermesStale = true
        route._hermesStaleReason = safeReason
      }
    }
  }

  function publishRouteFromRawStream (dhtEntry, publicKey, rawStream, gatewayId = '') {
    const dht = dhtEntry && dhtEntry.dht
    const pool = dht && dht._socketPool
    const map = !dhtEntry?.destroyed && rawStream?.socket ? getRoutesMap(dht) : null
    if (!map) return null
    const id = b4a.toString(publicKey, 'hex')
    rememberTargetHash(dhtEntry, publicKey, id)
    dhtEntry.nonReusableTargets.delete(id)
    const activeEst = dhtEntry.establishments.get(id)
    if (activeEst) activeEst.routePublished = true
    const socket = rawStream.socket
    const address = (rawStream.remoteHost !== undefined || rawStream.remotePort !== undefined) ? { host: rawStream.remoteHost, port: rawStream.remotePort } : null
    const existing = map.get(id) || null
    let caller = dhtEntry.rawStreamToCaller.get(rawStream) || null
    if (!caller) {
      for (const s of streams.values()) {
        if (s.dhtEntry === dhtEntry && s.udx && s.udx.rawStream === rawStream) {
          caller = { entry: s, isAnchor: false }
          break
        }
      }
    }
    const callerEntry = caller && !caller.isAnchor ? caller.entry : null
    const publishSid = callerEntry ? callerEntry.streamId : null
    const resolvedGw = gatewayId || callerEntry?.gatewayId || existing?._hermesGw || dhtEntry.targetGateways.get(id) || ''

    let activeRoute
    if (existing && !existing._hermesStale && existing.socket === socket && sameAddress(existing.address, address)) {
      activeRoute = ensureRouteMeta(dhtEntry, id, existing, resolvedGw)
      try { pool?.setReusable?.(socket, true) } catch {}
    } else {
      if (existing) evictRoute(dhtEntry, id, null, existing.socket, null, resolvedGw, { closeMatchingAnchors: false, keepSocket: socket })
      const routeGen = ++nextRouteGen
      let evictedExplicitly = false
      let route = null
      const gc = () => {
        if (map.get(id) === route) map.delete(id)
        socket?.removeListener?.('close', gc)
        if (!evictedExplicitly) recordDiagnostic(route._hermesGw || '', dhtEntry, 'route_evict', 'route', 'SOCKET_CLOSED', null, 0, { routeGen, reason: 'socket_closed' })
      }
      route = {
        socket, address: address || { host: rawStream.remoteHost, port: rawStream.remotePort }, gc,
        _hermesRouteGen: routeGen, _hermesStale: false, _hermesStaleReason: null, _hermesGw: resolvedGw,
        _hermesMarkEvicted: () => { evictedExplicitly = true }
      }
      map.set(id, route)
      socket?.on?.('close', gc)
      try { pool?.setReusable?.(socket, true) } catch {}
      activeRoute = route
      recordDiagnostic(resolvedGw, dhtEntry, 'route_publish', 'route', null, null, 0, { routeGen, reason: existing ? 'replaced' : 'fresh', sid: publishSid })
    }

    const capturedGen = activeRoute._hermesRouteGen
    rawStream.once?.('error', () => {
      const cur = map.get(id)
      if (cur && cur._hermesRouteGen === capturedGen) evictRoute(dhtEntry, id, capturedGen, socket, 'stream_error', cur._hermesGw || '')
      else if (socket && (!cur || cur.socket !== socket)) unreuseSocket(dht, socket)
    })

    let woke = false
    for (const q of dhtEntry.dialQueue) {
      if (!q.closed && !q.opened && q.targetKeyHex === id && q.waitForPunchCooldown) {
        q.waitForPunchCooldown = false; q.waitForFocused = false; q.retryAt = 0; woke = true
      }
    }
    if (woke && !closed && !suspended && !desiredSuspended) queueMicrotask(() => { if (!dhtEntry.destroyed && !closed) scheduleNextDial(dhtEntry) })
    return activeRoute
  }

  function abortAttemptForSupersededOrJoin (entry) {
    const oldUdx = entry.udx
    entry.udx = null; entry.probingRouteGen = null
    entry.abortCurrentAttempt?.(); entry.abortCurrentAttempt = null
    try { oldUdx?.destroy() } catch {}
  }

  function joinEstablishment (dhtEntry, entry, est) {
    entry.establishment = est; entry.isEstablishmentLeader = false; entry.phase = 'single_flight'; entry.queuedAt = now()
    if (!est.followers.includes(entry)) est.followers.push(entry)
    if (isEntryFocused(dhtEntry, entry)) est.focused = true
    recordDiagnostic(entry.gatewayId, dhtEntry, 'single_flight_join', 'single_flight', null, false, now() - entry.startedAt, {
      queueOwner: est.leader ? est.leader.gatewayId : null, focused: entry.focused, sid: entry.streamId
    })
  }

  function coordinateReuseFailure (dhtEntry, entry, targetKeyHex, failedRouteGen, evicted) {
    const curRoute = getRoutesMap(dhtEntry.dht)?.get(targetKeyHex) || null
    if (curRoute && !curRoute._hermesStale && typeof curRoute._hermesRouteGen === 'number' && curRoute._hermesRouteGen !== failedRouteGen && entry.routeRestarts < MAX_ROUTE_RESTARTS) {
      entry.routeRestarts += 1
      abortAttemptForSupersededOrJoin(entry)
      queueMicrotask(() => { if (!entry.closed && !entry.opened && !suspended && !desiredSuspended && !dhtEntry.destroyed) startConnectAttempt(entry) })
      return
    }
    const curEst = dhtEntry.establishments.get(targetKeyHex)
    if (curEst && !curEst.settled && curEst.dhtGen === dhtEntry.dhtGen) {
      if (curEst.leader !== entry) { abortAttemptForSupersededOrJoin(entry); joinEstablishment(dhtEntry, entry, curEst) }
      return
    }
    const est = { targetKeyHex, dhtEntry, dhtGen: dhtEntry.dhtGen, failedRouteGen, leader: entry, focused: isEntryFocused(dhtEntry, entry), followers: [], settled: false, routePublished: false }
    dhtEntry.establishments.set(targetKeyHex, est)
    entry.establishment = est; entry.isEstablishmentLeader = true
    if (evicted) {
      for (const other of streams.values()) {
        if (other !== entry && !other.closed && !other.opened && other.dhtEntry === dhtEntry && other.targetKeyHex === targetKeyHex && other.probingRouteGen === failedRouteGen) {
          abortAttemptForSupersededOrJoin(other)
          joinEstablishment(dhtEntry, other, est)
        }
      }
    }
  }

  // Instance-level HyperDHT 6.37.0 hooks (pinned in `worklet-testnet.test.mjs`).
  function installDhtRouteHooks (dhtEntry) {
    const dht = dhtEntry && dhtEntry.dht
    const routes = dht?._socketPool?.routes
    const router = dht?._router
    const canRoutes = Boolean(routes && routes._routes instanceof Map && typeof routes.add === 'function')
    const canHs = Boolean(router && typeof router.peerHandshake === 'function')
    const canReq = Boolean(dht && typeof dht.request === 'function')
    const canSess = Boolean(dht && typeof dht.session === 'function')
    if (!canRoutes || !canHs || !canReq || !canSess) {
      recordDiagnostic('', dhtEntry, 'hooks_disabled', 'lifecycle', null, null, 0, { reason: 'hooks_unavailable' })
    }
    if (canSess && !dht.__hermesSessionWrapped) {
      dht.__hermesSessionWrapped = true
      const orig = dht.session.bind(dht)
      dht.session = function wrappedSession () { const s = orig(); if (s && dhtEntry._dialingCaller) dhtEntry.sessionToCaller.set(s, dhtEntry._dialingCaller); return s }
    }
    if (typeof dht?.createRawStream === 'function' && !dht.__hermesRawStreamWrapped) {
      dht.__hermesRawStreamWrapped = true
      const origCreateRaw = dht.createRawStream.bind(dht)
      dht.createRawStream = function wrappedCreateRawStream (opts) {
        const rs = origCreateRaw(opts)
        if (rs && dhtEntry._dialingCaller) dhtEntry.rawStreamToCaller.set(rs, dhtEntry._dialingCaller)
        return rs
      }
    }
    if (canReq && !dht.__hermesRequestWrapped) {
      dht.__hermesRequestWrapped = true
      const orig = dht.request.bind(dht)
      dht.request = function wrappedRequest (msg, to, opts) {
        const probeRetries = dhtEntry._reuseProbeRetries
        if (probeRetries === null) return orig(msg, to, opts)
        dhtEntry._reuseProbeRetries = null
        if (probeRetries === 0) {
          return orig(msg, to, opts ? { ...opts, retry: false } : { retry: false })
        }
        const inflight = dht.io && Array.isArray(dht.io.inflight) ? dht.io.inflight : null
        const prevLen = inflight ? inflight.length : 0
        const p = orig(msg, to, opts ? { ...opts, retries: probeRetries } : { retries: probeRetries })
        if (inflight && inflight.length > prevLen) {
          const req = inflight[inflight.length - 1]
          if (req && (!opts?.socket || req.socket === opts.socket) && req.retries > probeRetries) {
            req.retries = probeRetries
          }
        }
        return p
      }
    }
    if (canRoutes && !routes.__hermesWrapped) {
      routes.__hermesWrapped = true
      const origAdd = routes.add.bind(routes)
      routes.add = function wrappedRoutesAdd (publicKey, rawStream) {
        if (!rawStream) return origAdd(publicKey, rawStream)
        const onConnect = () => { publishRouteFromRawStream(dhtEntry, publicKey, rawStream) }
        if (rawStream.socket) onConnect()
        else (rawStream.once || rawStream.on)?.call(rawStream, 'connect', onConnect)
      }
    }
    if (canHs && !router.__hermesWrapped) {
      router.__hermesWrapped = true
      const origPeerHandshake = router.peerHandshake.bind(router)
      router.peerHandshake = async function wrappedPeerHandshake (target, opts, to) {
        const socket = opts && opts.socket
        if (!socket || socket === dht.socket) return origPeerHandshake(target, opts, to)
        const map = getRoutesMap(dht)
        const targetHex = b4a.isBuffer(target) ? b4a.toString(target, 'hex') : (typeof target === 'string' ? target : '')
        const caller = (opts && opts.session && dhtEntry.sessionToCaller.get(opts.session)) || null
        const streamEntry = caller && !caller.isAnchor ? caller.entry : null
        const keyHex = (targetHex && (dhtEntry.targetHashToKey.get(targetHex) || (map && map.has(targetHex) ? targetHex : null))) ||
          (streamEntry && streamEntry.cachedSocket === socket ? streamEntry.targetKeyHex : null)
        const matchedRoute = keyHex && map ? map.get(keyHex) : null

        const staleCallerSocket = streamEntry
          ? (streamEntry.cachedSocket === socket && streamEntry.cachedRouteGen !== null)
          : Boolean(caller?.isAnchor && caller.anchor?.routeSocket === socket)
        const expectedGen = streamEntry ? streamEntry.cachedRouteGen : (caller?.isAnchor ? caller.anchor.routeGen : null)
        if (staleCallerSocket && (!matchedRoute || matchedRoute.socket !== socket || (expectedGen !== null && matchedRoute._hermesRouteGen !== expectedGen))) {
          if (streamEntry && !streamEntry.closed && !streamEntry.opened && !suspended && !desiredSuspended && !dhtEntry.destroyed) {
            coordinateReuseFailure(dhtEntry, streamEntry, streamEntry.targetKeyHex, streamEntry.cachedRouteGen, false)
          } else if (caller?.isAnchor && caller.anchor && !caller.anchor.closed) {
            closeAnchor(caller.anchor, { recordClose: caller.anchor.opened, closeCode: 'ROUTE_EVICTED', graceful: false, keepKeyPair: false })
          }
          throw Object.assign(new Error('Route superseded before reuse probe'), { code: 'REQUEST_DESTROYED' })
        }
        // Match BOTH target AND socket (m2) so a handshake for another target never evicts the wrong route.
        if (!matchedRoute || matchedRoute.socket !== socket) return origPeerHandshake(target, opts, to)
        ensureRouteMeta(dhtEntry, keyHex, matchedRoute)
        const expectedRouteGen = matchedRoute._hermesRouteGen
        const sid = streamEntry ? streamEntry.streamId : null
        const gwId = streamEntry?.gatewayId || matchedRoute._hermesGw || dhtEntry.targetGateways.get(keyHex) || ''
        const attemptStart = now()
        if (streamEntry) streamEntry.probingRouteGen = expectedRouteGen
        recordDiagnostic(gwId, dhtEntry, 'route_reuse_try', 'retry_route', null, true, 0, { routeGen: expectedRouteGen, sid })
        let handshakePromise
        dhtEntry._reuseProbeRetries = getReuseProbeRetries(dhtEntry, keyHex, expectedRouteGen, gwId)
        try { handshakePromise = origPeerHandshake(target, opts, to) } finally { dhtEntry._reuseProbeRetries = null }
        try {
          const res = await handshakePromise
          if (streamEntry && streamEntry.probingRouteGen === expectedRouteGen) streamEntry.probingRouteGen = null
          return res
        } catch (err) {
          if (streamEntry && streamEntry.probingRouteGen === expectedRouteGen) streamEntry.probingRouteGen = null
          const errCode = extractDiagnosticErrorCode(err, classifyDialError(err))
          if (errCode !== 'REQUEST_DESTROYED' && errCode !== 'IO_SUSPENDED') {
            recordDiagnostic(gwId, dhtEntry, 'route_reuse_fail', 'retry_route', errCode, true, now() - attemptStart, { routeGen: expectedRouteGen, sid })
            const evicted = evictRoute(dhtEntry, keyHex, expectedRouteGen, socket, 'reuse_fail', gwId, { errorCode: errCode })
            if (streamEntry && !streamEntry.closed && !streamEntry.opened && !suspended && !desiredSuspended && !dhtEntry.destroyed) {
              coordinateReuseFailure(dhtEntry, streamEntry, keyHex, expectedRouteGen, evicted)
            }
          }
          throw err
        }
      }
    }
  }

  function connectDht (dhtEntry, caller, targetBuf, opts) {
    dhtEntry._dialingCaller = caller
    try { return dhtEntry.dht.connect(targetBuf, opts) } finally { dhtEntry._dialingCaller = null }
  }

  // HyperDHT `6.37.0` private-field inspection (all fields pinned in `worklet-testnet.test.mjs`).
  // Skipping `reusableSocket: true` on non-pooled `dht.socket` routes avoids upstream `connect.js:176-179`
  // unhandled rejections when `retryRoute` fails without try/catch.
  function getCachedRoute (dht, targetBuf) {
    try {
      const routes = dht && dht._socketPool && dht._socketPool.routes
      return (routes && typeof routes.get === 'function') ? (routes.get(targetBuf) || null) : null
    } catch {
      return null
    }
  }

  function shouldReuseSocket (dht, targetBuf) {
    try {
      const pool = dht && dht._socketPool
      const route = getCachedRoute(dht, targetBuf)
      if (!route) return true
      if (route._hermesStale) return false
      if (route.socket && route.socket === dht.socket) {
        const ref = typeof pool.lookup === 'function' ? pool.lookup(route.socket) : null
        if (!ref) return false
      }
      return true
    } catch {
      return true
    }
  }

  function getAnchorableRoute (dhtEntry, targetBuf, targetKeyHex = null) {
    const dht = dhtEntry && dhtEntry.dht
    if (!dht) return null
    const route = getCachedRoute(dht, targetBuf)
    if (!route || route._hermesStale || (route.socket && route.socket === dht.socket)) return null
    if (!shouldReuseSocket(dht, targetBuf)) return null
    const keyHex = targetKeyHex || b4a.toString(targetBuf, 'hex')
    ensureRouteMeta(dhtEntry, keyHex, route)
    return { hyperRoute: route, routeGen: typeof route._hermesRouteGen === 'number' ? route._hermesRouteGen : null }
  }

  function findAnchorForTarget (dhtEntry, targetKeyHex, gatewayId = '') {
    if (gatewayId) {
      const a = anchors.get(gatewayId)
      if (a && !a.closed && a.dhtEntry === dhtEntry && a.targetKeyHex === targetKeyHex) return a
    }
    for (const a of anchors.values()) {
      if (!a.closed && a.dhtEntry === dhtEntry && a.targetKeyHex === targetKeyHex) return a
    }
    return null
  }

  function getAnchorExpectedIntervalMs (anchor) {
    if (anchor && anchor.observedIntervalMs > 0) return anchor.observedIntervalMs
    if (keepaliveHeartbeatTimeoutMs <= 0) return 0
    const defaultJitter = Math.min(5000, Math.round(keepaliveHeartbeatTimeoutMs / 7))
    return Math.max(1, Math.floor((keepaliveHeartbeatTimeoutMs - defaultJitter) / 2))
  }

  function isRouteLivenessKnown (dhtEntry, targetKeyHex, routeGen, gatewayId = '') {
    const anchor = findAnchorForTarget(dhtEntry, targetKeyHex, gatewayId)
    if (!anchor || !anchor.opened || anchor.stale || anchor.lastHeartbeatAt <= 0) return false
    if (routeGen !== null && anchor.routeGen !== routeGen) return false
    const intervalMs = getAnchorExpectedIntervalMs(anchor)
    if (intervalMs <= 0) return true
    const jitterMs = Math.min(5000, Math.round(intervalMs / 3))
    return (now() - anchor.lastHeartbeatAt) <= intervalMs + jitterMs
  }

  function isKeepaliveUnsupported (targetKeyHex, gatewayId = '') {
    if (gatewayId && unsupportedKeepalive.get(gatewayId) === targetKeyHex) return true
    for (const tk of unsupportedKeepalive.values()) {
      if (tk === targetKeyHex) return true
    }
    return false
  }

  function getReuseProbeRetries (dhtEntry, targetKeyHex, routeGen, gatewayId = '') {
    if (isRouteLivenessKnown(dhtEntry, targetKeyHex, routeGen, gatewayId)) return null
    if (isKeepaliveUnsupported(targetKeyHex, gatewayId)) return 1
    return 0
  }

  function getAnchorHeartbeatTimeoutMs (anchor) {
    if (keepaliveHeartbeatTimeoutMs <= 0) return 0
    if (anchor && anchor.observedIntervalMs > 0) {
      const jitter = Math.min(5000, Math.round(keepaliveHeartbeatTimeoutMs / 7))
      return Math.max(keepaliveHeartbeatTimeoutMs, Math.min(150000, Math.round(anchor.observedIntervalMs * 2 + jitter)))
    }
    if (anchor && anchor.heartbeatCount === 1) {
      return Math.min(65000, Math.max(keepaliveHeartbeatTimeoutMs, Math.round(keepaliveHeartbeatTimeoutMs * 2)))
    }
    return keepaliveHeartbeatTimeoutMs
  }

  function evaluateAnchorWatchdog (anchor, fromTimer = false) {
    if (!anchor || anchor.closed || anchor.stale || !anchor.opened || anchor.lastHeartbeatAt <= 0) return
    const timeoutMs = getAnchorHeartbeatTimeoutMs(anchor)
    if (timeoutMs <= 0) return
    const t = now()
    if (anchor.freezeGraceUntil > 0) {
      if (fromTimer || t >= anchor.freezeGraceUntil) tripAnchorWatchdog(anchor)
      return
    }
    if (!fromTimer && t - anchor.lastHeartbeatAt < timeoutMs) return
    if (!anchor.freezeGraceUsed && anchor.watchdogDueAt > 0 && t - anchor.watchdogDueAt > WATCHDOG_FREEZE_OVERDUE_MS) {
      const graceMs = Math.min(5000, Math.max(50, Math.floor(timeoutMs / 4)))
      anchor.freezeGraceUsed = true
      anchor.freezeGraceUntil = t + graceMs
      armAnchorWatchdog(anchor, graceMs)
      return
    }
    tripAnchorWatchdog(anchor)
  }

  function checkAndEvictStaleRoute (dhtEntry, targetBuf, targetKeyHex, gatewayId = '') {
    if (!dhtEntry || dhtEntry.destroyed) return null
    evaluateAnchorWatchdog(findAnchorForTarget(dhtEntry, targetKeyHex, gatewayId), false)
    const map = getRoutesMap(dhtEntry.dht)
    const route = map ? map.get(targetKeyHex) : getCachedRoute(dhtEntry.dht, targetBuf)
    if (route && route._hermesStale) {
      const staleReason = route._hermesStaleReason || 'stale'
      evictRoute(
        dhtEntry,
        targetKeyHex,
        typeof route._hermesRouteGen === 'number' ? route._hermesRouteGen : null,
        route.socket || null,
        staleReason,
        gatewayId || route._hermesGw || '',
        { errorCode: staleReason === 'heartbeat_timeout' ? 'HEARTBEAT_TIMEOUT' : null }
      )
    }
    return getCachedRoute(dhtEntry.dht, targetBuf)
  }

  function readLocalDhtNat (dht) {
    let randomized = null
    let firewalled = null
    try { if (dht && typeof dht.randomized === 'boolean') randomized = dht.randomized } catch {}
    try { if (dht && typeof dht.firewalled === 'boolean') firewalled = dht.firewalled } catch {}
    return { randomized, firewalled }
  }

  function consumeBootWaitMs (entry) {
    const v = entry.bootWaitMs !== null ? entry.bootWaitMs : (entry.phase === 'bootstrap' ? Math.max(0, Math.round(now() - entry.startedAt)) : null)
    entry.bootWaitMs = null
    return v
  }

  function entryDiagExtra (entry, extra = null) {
    const queueWaitMs = entry.totalQueueWaitMs + (entry.queuedAt > 0 ? Math.max(0, now() - entry.queuedAt) : 0)
    return {
      abortCause: entry.lastAbortCause, queueWaitMs, bootWaitMs: consumeBootWaitMs(entry),
      localNat: entry.localNat, remoteNat: entry.remoteNat, focused: entry.focused, sid: entry.streamId,
      ...(extra || {})
    }
  }

  function recordDiagnostic (gatewayId, dhtEntry, event, phase = 'init', errorCode = null, reusedRoute = null, durationMs = 0, extra = null) {
    if (typeof gatewayId === 'string' && gatewayId.startsWith('p2p-probe-')) return
    const prefix = gatewayIdPrefix(gatewayId)
    const t = now()
    const ts = new Date(Math.max(0, Math.floor(t))).toISOString()
    const monoMs = Math.max(0, Math.round(readMonoNow() - hostStartedMono))
    const dur = Math.max(0, Math.round(Number(durationMs || 0)))
    const nat = readLocalDhtNat(dhtEntry && dhtEntry.dht)
    const routeGen = extra && typeof extra.routeGen === 'number' && Number.isFinite(extra.routeGen) ? Math.max(0, Math.trunc(extra.routeGen)) : null
    const sid = extra && typeof extra.sid === 'number' && extra.sid > 0 ? Math.trunc(extra.sid) : null
    if (event === 'dial_ok' && reusedRoute === true && diagnosticEvents.length > 0) {
      const last = diagnosticEvents[diagnosticEvents.length - 1]
      if (last.event === 'dial_ok' && last.reused_route === true && last.gateway_prefix === prefix && (last.route_gen ?? null) === routeGen &&
        last.boot_wait_ms === undefined && typeof extra?.bootWaitMs !== 'number') {
        last.ts = ts; last.mono_ms = monoMs; last.duration_ms = dur; last.randomized = nat.randomized; last.firewalled = nat.firewalled
        if (sid !== null) last.sid = sid
        last.count = (last.count || 1) + 1
        return
      }
    }
    const ev = {
      seq: ++nextDiagSeq, ts, mono_ms: monoMs, gateway_prefix: prefix,
      event: String(event || 'dial_error'), phase: String(phase || 'init'),
      error_code: errorCode ? sanitiseDiagCode(errorCode) : null,
      randomized: nat.randomized, firewalled: nat.firewalled,
      reused_route: typeof reusedRoute === 'boolean' ? reusedRoute : null, duration_ms: dur
    }
    if (routeGen !== null) ev.route_gen = routeGen
    if (sid !== null) ev.sid = sid
    if (extra) {
      if (extra.abortCause) ev.abort_cause = sanitiseDiagToken(extra.abortCause)
      if (extra.queueOwner) { const a = gatewayIdPrefix(extra.queueOwner); if (a) ev.queue_owner = a }
      if (typeof extra.queueWaitMs === 'number' && extra.queueWaitMs > 0) ev.queue_wait_ms = Math.round(extra.queueWaitMs)
      if (typeof extra.bootWaitMs === 'number' && extra.bootWaitMs >= 0) ev.boot_wait_ms = Math.round(extra.bootWaitMs)
      if (typeof extra.retryDelayMs === 'number' && extra.retryDelayMs >= 0) ev.retry_delay_ms = Math.round(extra.retryDelayMs)
      if (extra.localNat) ev.local_nat = sanitiseDiagToken(extra.localNat)
      if (extra.remoteNat) ev.remote_nat = sanitiseDiagToken(extra.remoteNat)
      if (typeof extra.focused === 'boolean') ev.focused = extra.focused
      if (typeof extra.hbAgeMs === 'number' && extra.hbAgeMs >= 0) ev.hb_age_ms = Math.round(extra.hbAgeMs)
      if (extra.reason) ev.reason = sanitiseDiagToken(extra.reason)
    }
    diagnosticEvents.push(ev)
    while (diagnosticEvents.length > MAX_DIAGNOSTIC_EVENTS) { diagnosticEvents.shift(); droppedDiagnosticEvents += 1 }
  }

  function zeroizeKeyPair (kp) {
    try { if (kp && kp.secretKey && typeof kp.secretKey.fill === 'function') kp.secretKey.fill(0) } catch {}
  }

  function getDhtRandomPunchInterval (dhtEntry) {
    const dht = dhtEntry.dht
    return (dht && typeof dht._randomPunchInterval === 'number' && dht._randomPunchInterval > 0)
      ? dht._randomPunchInterval
      : randomPunchIntervalMs
  }

  function getRetryMarginMs (interval) {
    return Math.min(250, Math.max(5, Math.ceil(interval * 0.1)))
  }

  function getMinRetryBudgetMs (interval) {
    return Math.min(DEFAULT_MIN_RETRY_BUDGET_MS, Math.max(20, Math.floor(interval / 2)))
  }

  function getRandomPunchWaitMs (dhtEntry) {
    const dht = dhtEntry.dht
    const interval = getDhtRandomPunchInterval(dhtEntry)
    const activeRandom = dht && typeof dht._randomPunches === 'number' ? dht._randomPunches : 0
    const limit = dht && typeof dht._randomPunchLimit === 'number' && dht._randomPunchLimit > 0 ? dht._randomPunchLimit : 1
    if (activeRandom >= limit) return Math.max(10, Math.min(250, interval))
    const last = dht && typeof dht._lastRandomPunch === 'number' ? dht._lastRandomPunch : 0
    if (last <= 0) return 0
    const elapsed = now() - last
    const needed = interval + getRetryMarginMs(interval)
    return elapsed < needed ? (needed - elapsed) : 0
  }

  function classifyRetryPlan (dhtEntry, entry, errorCode) {
    const localWait = getRandomPunchWaitMs(dhtEntry)
    const interval = getDhtRandomPunchInterval(dhtEntry)
    const margin = getRetryMarginMs(interval)
    const isRandomPhase = entry.phase === 'random_punch'
    if (errorCode === 'PEER_BUSY') {
      return {
        abortCause: 'remote_busy',
        delayMs: Math.max(isRandomPhase ? localWait : 0, interval + margin),
        waitForPunchCooldown: isRandomPhase
      }
    }
    if (errorCode === 'HOLEPUNCH_PROBE_TIMEOUT') {
      return {
        abortCause: 'probe_timeout',
        delayMs: Math.min(interval, 2000 * (2 ** Math.min(entry.punchRetries, 3))),
        waitForPunchCooldown: false
      }
    }
    // Apply HyperDHT's local random-punch cooldown ONLY to attempts that need random punching.
    if (isRandomPhase && localWait > 0) {
      return { abortCause: 'dht_cooldown', delayMs: localWait, waitForPunchCooldown: true }
    }
    return {
      abortCause: 'other',
      delayMs: Math.min(interval, 1000 * (2 ** Math.min(entry.punchRetries, 3))),
      waitForPunchCooldown: isRandomPhase
    }
  }

  function computeOpenErrorRetryAfterMs (dhtEntry, entry, code) {
    if (!dhtEntry || dhtEntry.destroyed) return 0
    if (code === 'PEER_BUSY') {
      const interval = getDhtRandomPunchInterval(dhtEntry)
      const remaining = entry.retryAt > 0 ? Math.max(0, entry.retryAt - now()) : (interval + getRetryMarginMs(interval))
      return Math.ceil(Math.max(remaining, getRandomPunchWaitMs(dhtEntry)))
    }
    if (code === 'HOLEPUNCH_ABORTED' && (entry.phase === 'random_punch' || entry.waitForPunchCooldown)) {
      return Math.ceil(getRandomPunchWaitMs(dhtEntry))
    }
    return 0
  }

  function zeroizeEntryKeyPair (entry) {
    if (entry.keyPair) {
      zeroizeKeyPair(entry.keyPair)
      entry.keyPair = null
    }
  }

  function releaseEntryBufferedBytes (entry) {
    if (entry.queuedBytes > 0) {
      globalBufferedBytes = Math.max(0, globalBufferedBytes - entry.queuedBytes)
      entry.queuedBytes = 0
    }
    if (entry.txBufferedBytes > 0) {
      globalBufferedBytes = Math.max(0, globalBufferedBytes - entry.txBufferedBytes)
      entry.txBufferedBytes = 0
    }
    entry.outboundQueue.length = 0
  }

  function maybeGrantHostWindow (entry) {
    if (entry.closed || entry.udxWritePaused) return
    if (entry.unackedFromHost < WINDOW_REFILL_THRESHOLD) return
    if (globalBufferedBytes >= GLOBAL_WORKLET_BUFFER_CAP) return
    const delta = entry.unackedFromHost
    entry.unackedFromHost = 0
    writeIpc(encodeWindowUpdate(entry.streamId, delta))
  }

  function flushDeferredHostWindows () {
    if (globalBufferedBytes >= GLOBAL_WORKLET_BUFFER_CAP) return
    for (const entry of streams.values()) {
      maybeGrantHostWindow(entry)
      if (globalBufferedBytes >= GLOBAL_WORKLET_BUFFER_CAP) break
    }
  }

  function queueDialRetry (entry, plan, retryAt, expAt, classified, diagCode, { incRetries = false, overwriteError = false, owner = null } = {}) {
    const dhtEntry = entry.dhtEntry
    if (expAt >= entry.deadlineAt - getMinRetryBudgetMs(getDhtRandomPunchInterval(dhtEntry))) return false
    const t = now()
    if (incRetries) entry.punchRetries += 1
    entry.waitForPunchCooldown = Boolean(plan.waitForPunchCooldown)
    entry.waitForFocused = Boolean(plan.waitForFocused)
    entry.lastAbortCause = plan.abortCause || null
    entry.lastPunchError = (incRetries || overwriteError) ? classified : (entry.lastPunchError || classified)
    entry.lastPunchDiagCode = (incRetries || overwriteError) ? diagCode : (entry.lastPunchDiagCode || diagCode)
    entry.retryAt = retryAt; entry.queuedAt = t
    recordDiagnostic(entry.gatewayId, dhtEntry, 'dial_retry', entry.phase, diagCode, false, t - entry.startedAt, entryDiagExtra(entry, {
      abortCause: plan.abortCause, queueOwner: owner, queueWaitMs: 0, retryDelayMs: Math.max(0, retryAt - t)
    }))
    if (!dhtEntry.dialQueue.includes(entry)) dhtEntry.dialQueue.push(entry)
    scheduleNextDial(dhtEntry)
    return true
  }

  function promoteEstablishmentFollower (est, failure = null) {
    if (!est || est.settled) return
    const dhtEntry = est.dhtEntry
    const live = est.followers.filter((f) => !f.closed && !f.opened)
    est.followers = []
    const settle = () => {
      est.settled = true; est.leader = null
      if (dhtEntry?.establishments.get(est.targetKeyHex) === est) dhtEntry.establishments.delete(est.targetKeyHex)
    }
    const failAll = (list, c, m, d = c, ra = 0) => { for (const f of list) { f.establishment = null; failOpenEntry(f, c, m, d, { retryAfterMs: ra }) } }
    if (live.length === 0 || closed || !dhtEntry || dhtEntry.destroyed) { settle(); for (const f of live) f.establishment = null; return }
    if (suspended || desiredSuspended) { settle(); failAll(live, 'SUSPENDED', 'P2P runtime is suspended'); return }
    const t = now()
    if (failure) {
      if (!isPunchRetryableCode(failure.code) && failure.code !== 'TIMEOUT') { settle(); failAll(live, failure.code, failure.message, failure.diagCode, failure.retryAfterMs); return }
      est.backoff = { ...failure, untilAt: t + failure.delayMs }
    }
    const backoff = est.backoff && est.backoff.untilAt > t ? est.backoff : (est.backoff = null)
    const minBudget = getMinRetryBudgetMs(getDhtRandomPunchInterval(dhtEntry))
    const readyAt = backoff ? (backoff.waitForPunchCooldown ? Math.max(backoff.untilAt, t + getRandomPunchWaitMs(dhtEntry)) : backoff.untilAt) : t
    const eligible = backoff ? live.filter((f) => readyAt < f.deadlineAt - minBudget) : live
    const expired = backoff ? live.filter((f) => readyAt >= f.deadlineAt - minBudget) : []
    const retryAfterMs = backoff && backoff.retryAfterMs > 0 ? Math.max(1, Math.ceil(backoff.untilAt - t)) : 0
    if (eligible.length === 0) { settle(); failAll(expired, backoff.code, backoff.message, backoff.diagCode, retryAfterMs); return }
    const [nextLeader] = eligible.splice(Math.max(0, eligible.findIndex((f) => isEntryFocused(dhtEntry, f))), 1)
    est.leader = nextLeader; est.followers = eligible
    nextLeader.isEstablishmentLeader = true; nextLeader.establishment = est
    est.focused = isEntryFocused(dhtEntry, nextLeader) || eligible.some((f) => isEntryFocused(dhtEntry, f))
    failAll(expired, backoff?.code, backoff?.message, backoff?.diagCode, retryAfterMs)
    if (nextLeader.closed || nextLeader.opened || closed || dhtEntry.destroyed) return
    if (nextLeader.queuedAt > 0) { nextLeader.totalQueueWaitMs += Math.max(0, now() - nextLeader.queuedAt); nextLeader.queuedAt = 0 }
    if (backoff) {
      if (!queueDialRetry(nextLeader, backoff, backoff.untilAt, readyAt, { code: backoff.code, message: backoff.message }, backoff.diagCode, { overwriteError: true })) {
        failOpenEntry(nextLeader, backoff.code, backoff.message, backoff.diagCode, { retryAfterMs })
      }
      return
    }
    startConnectAttempt(nextLeader)
  }

  function settleEstablishmentOnOpen (est, leaderEntry) {
    if (!est || est.settled) return
    const dhtEntry = est.dhtEntry
    est.settled = true; est.leader = null
    if (dhtEntry?.establishments.get(est.targetKeyHex) === est) dhtEntry.establishments.delete(est.targetKeyHex)
    if (leaderEntry) { leaderEntry.establishment = null; leaderEntry.isEstablishmentLeader = false }
    for (const f of est.followers.splice(0)) {
      if (closed || !dhtEntry || dhtEntry.destroyed) return
      if (f.closed || f.opened) continue
      f.establishment = null; f.isEstablishmentLeader = false
      if (suspended || desiredSuspended) { failOpenEntry(f, 'SUSPENDED', 'P2P runtime is suspended'); continue }
      if (f.queuedAt > 0) { f.totalQueueWaitMs += Math.max(0, now() - f.queuedAt); f.queuedAt = 0 }
      startConnectAttempt(f)
    }
  }

  function destroyStreamEntry (streamId, { sendResetFrame = false, reason = '', reschedule = true } = {}) {
    const entry = streams.get(streamId)
    if (!entry) return false
    streams.delete(streamId)
    if (entry.openTimer) {
      clearTimeout(entry.openTimer)
      entry.openTimer = null
    }
    const dhtEntry = entry.dhtEntry
    const wasFocused = isEntryFocused(dhtEntry, entry)
    const est = entry.establishment
    const wasLeader = entry.isEstablishmentLeader
    entry.establishment = null
    entry.isEstablishmentLeader = false
    entry.probingRouteGen = null
    entry.abortCurrentAttempt = null
    entry.closed = true
    zeroizeEntryKeyPair(entry)
    releaseEntryBufferedBytes(entry)
    let releasedRandomPunch = false
    if (est && !est.settled) {
      if (wasLeader && est.leader === entry) est.leader = null
      else {
        const fIdx = est.followers.indexOf(entry)
        if (fIdx >= 0) est.followers.splice(fIdx, 1)
      }
    }
    if (dhtEntry) {
      const bIdx = dhtEntry.bootstrapWaiters.indexOf(entry)
      if (bIdx >= 0) {
        dhtEntry.bootstrapWaiters.splice(bIdx, 1)
        if (dhtEntry.bootstrapWaiters.length === 0) clearDhtBootstrapTimer(dhtEntry)
      }
      const qIdx = dhtEntry.dialQueue.indexOf(entry)
      if (qIdx >= 0) {
        dhtEntry.dialQueue.splice(qIdx, 1)
        if (dhtEntry.dialQueue.length === 0) clearDhtCooldownTimer(dhtEntry)
      }
      releasedRandomPunch = releaseRandomPunch(dhtEntry, entry)
    }
    const udx = entry.udx
    entry.udx = null
    try { udx?.destroy() } catch {}
    if (sendResetFrame) writeIpc(encodeReset(streamId, reason))
    flushDeferredHostWindows()
    if (reschedule && wasLeader && !entry.opened && est && !est.settled) {
      promoteEstablishmentFollower(est)
    }
    if (reschedule && (releasedRandomPunch || wasFocused) && dhtEntry && !dhtEntry.destroyed && !closed) {
      scheduleNextDial(dhtEntry)
    }
    return releasedRandomPunch
  }

  function flushEntryOutbound (entry) {
    if (entry.closed || ipcBackpressured) return
    while (entry.outboundQueue.length > 0 && entry.sendCredit > 0 && !ipcBackpressured) {
      const head = entry.outboundQueue[0]
      if (head.byteLength <= entry.sendCredit) {
        entry.outboundQueue.shift()
        entry.queuedBytes = Math.max(0, entry.queuedBytes - head.byteLength)
        globalBufferedBytes = Math.max(0, globalBufferedBytes - head.byteLength)
        entry.sendCredit -= head.byteLength
        if (!writeIpc(encodeFrame(FrameType.DATA, entry.streamId, head))) break
      } else {
        const piece = head.subarray(0, entry.sendCredit)
        entry.outboundQueue[0] = head.subarray(entry.sendCredit)
        entry.queuedBytes = Math.max(0, entry.queuedBytes - piece.byteLength)
        globalBufferedBytes = Math.max(0, globalBufferedBytes - piece.byteLength)
        entry.sendCredit = 0
        writeIpc(encodeFrame(FrameType.DATA, entry.streamId, piece))
        break
      }
    }

    if (entry.outboundQueue.length === 0) {
      if (entry.udxEnded && !entry.eofSentToHost) {
        entry.eofSentToHost = true
        writeIpc(encodeEof(entry.streamId))
        maybeCleanupCleanStream(entry)
      } else if (!entry.udxEnded && entry.sendCredit > 0 && !ipcBackpressured && entry.udxPaused) {
        entry.udxPaused = false
        try { entry.udx.resume() } catch {}
      }
    }
    flushDeferredHostWindows()
  }

  function maybeCleanupCleanStream (entry) {
    const writeDone = entry.udxWriteFinished || entry.udxClosed || entry.udx.writableFinished === true
    if (
      entry.eofSentToHost &&
      (entry.hostEofReceived || entry.udxClosed) &&
      writeDone &&
      entry.txBufferedBytes === 0 &&
      !entry.closed
    ) {
      entry.closed = true
      streams.delete(entry.streamId)
      releaseEntryBufferedBytes(entry)
      if (entry.lateHostDataDropped) {
        writeIpc(encodeReset(entry.streamId, 'stream closed before write could be sent'))
      }
      flushDeferredHostWindows()
    }
  }

  function enqueueFromUdx (entry, chunk) {
    if (entry.closed || !chunk || chunk.byteLength === 0) return
    let offset = 0
    while (offset < chunk.byteLength) {
      const end = Math.min(offset + MAX_FRAME_PAYLOAD, chunk.byteLength)
      let slice = chunk.subarray(offset, end)
      offset = end

      if (entry.outboundQueue.length === 0 && !ipcBackpressured && entry.sendCredit > 0) {
        const directLen = Math.min(slice.byteLength, entry.sendCredit)
        const direct = slice.subarray(0, directLen)
        entry.sendCredit -= directLen
        writeIpc(encodeFrame(FrameType.DATA, entry.streamId, direct))
        if (directLen === slice.byteLength) continue
        slice = slice.subarray(directLen)
      }

      if (globalBufferedBytes + slice.byteLength > GLOBAL_WORKLET_BUFFER_CAP) {
        destroyStreamEntry(entry.streamId, {
          sendResetFrame: true,
          reason: 'worklet global buffer cap (8 MiB) exceeded'
        })
        return
      }

      const copy = b4a.from(slice)
      entry.outboundQueue.push(copy)
      entry.queuedBytes += copy.byteLength
      globalBufferedBytes += copy.byteLength
      if (!entry.udxPaused) {
        entry.udxPaused = true
        try { entry.udx.pause() } catch {}
      }
    }

    if (entry.sendCredit === 0 && !entry.udxPaused) {
      entry.udxPaused = true
      try { entry.udx.pause() } catch {}
    }
  }

  function sendOpenError (entry, code, message, retryAfterMs = 0) {
    const clampedRetry = retryAfterMs > 0 ? Math.min(60000, Math.ceil(retryAfterMs)) : 0
    sendControl({
      op: 'open_error',
      proto: IPC_PROTOCOL_VERSION,
      req_id: entry.reqId,
      stream_id: entry.streamId,
      code,
      message,
      ...(clampedRetry > 0 ? { retry_after_ms: clampedRetry } : {})
    })
  }

  function failOpenEntry (entry, code, message, diagCode = null, extra = null) {
    if (entry.opened || entry.closed) return
    const dhtEntry = entry.dhtEntry
    const est = entry.isEstablishmentLeader ? entry.establishment : null
    const wasFocused = isEntryFocused(dhtEntry, entry)
    const retryAfterMs = typeof extra?.retryAfterMs === 'number'
      ? extra.retryAfterMs
      : computeOpenErrorRetryAfterMs(dhtEntry, entry, code)
    recordDiagnostic(entry.gatewayId, dhtEntry, 'dial_error', entry.phase, diagCode || code, false, now() - entry.startedAt, entryDiagExtra(entry, extra))
    const released = destroyStreamEntry(entry.streamId, { sendResetFrame: false, reschedule: false })
    sendOpenError(entry, code, message, retryAfterMs)
    if (est && !est.settled) {
      const plan = isPunchRetryableCode(code) ? classifyRetryPlan(dhtEntry, entry, code) : null
      const remRetry = entry.retryAt > 0 ? Math.max(0, entry.retryAt - now()) : 0
      const localWait = (entry.phase === 'random_punch' || entry.waitForPunchCooldown) ? getRandomPunchWaitMs(dhtEntry) : 0
      const delayMs = plan
        ? Math.max(retryAfterMs, remRetry > 0 ? remRetry : plan.delayMs)
        : (code === 'TIMEOUT' ? Math.max(localWait, Math.min(getDhtRandomPunchInterval(dhtEntry), 1000)) : 0)
      promoteEstablishmentFollower(est, {
        code, message, diagCode: diagCode || code, retryAfterMs, delayMs,
        waitForPunchCooldown: Boolean(plan?.waitForPunchCooldown || localWait > 0),
        abortCause: plan ? plan.abortCause : (localWait > 0 ? 'dht_cooldown' : 'other')
      })
    }
    if ((released || wasFocused) && dhtEntry && !dhtEntry.destroyed && !closed) scheduleNextDial(dhtEntry)
  }

  // Keepalive anchor: at most one `GET /_hermes-p2p/v1/keepalive` stream per gateway so
  // HyperDHT's 3 s LINGER_TIME does not drop the punched SocketRef. Strictly reuse-only.
  function closeAnchor (anchor, { recordClose = false, closeCode = null, closeReason = null, graceful = false, keepKeyPair = false } = {}) {
    if (!anchor || anchor.closed) return
    anchor.closed = true
    if (anchors.get(anchor.gatewayId) === anchor) anchors.delete(anchor.gatewayId)
    if (anchor.openTimer) { clearTimeout(anchor.openTimer); anchor.openTimer = null }
    if (anchor.heartbeatTimer) { clearTimeout(anchor.heartbeatTimer); anchor.heartbeatTimer = null }
    if (anchor.parser) { anchor.parser.abort(); anchor.parser = null }
    const udx = anchor.udx
    anchor.udx = null
    if (udx) {
      if (graceful) {
        try {
          udx.end()
          const t = setTimeout(() => { try { udx.destroy() } catch {} }, KEEPALIVE_GRACEFUL_CLOSE_MS)
          if (t.unref) t.unref()
          udx.once('close', () => clearTimeout(t))
        } catch { try { udx.destroy() } catch {} }
      } else {
        try { udx.destroy() } catch {}
      }
    }
    if (recordClose) {
      const origin = anchor.opened && anchor.openedAt > 0 ? anchor.openedAt : anchor.startedAt
      const hbAgeMs = anchor.lastHeartbeatAt > 0 ? Math.max(0, Math.round(now() - anchor.lastHeartbeatAt)) : null
      recordDiagnostic(anchor.gatewayId, anchor.dhtEntry, 'keepalive_close', anchor.phase, closeCode, anchor.reusedRoute, now() - origin, {
        routeGen: anchor.routeGen,
        hbAgeMs,
        reason: closeReason
      })
    }
    if (!keepKeyPair) { zeroizeKeyPair(anchor.keyPair); anchor.keyPair = null }
  }

  function armAnchorWatchdog (anchor, customDelayMs = null) {
    if (anchor.heartbeatTimer) {
      clearTimeout(anchor.heartbeatTimer)
      anchor.heartbeatTimer = null
    }
    const timeoutMs = getAnchorHeartbeatTimeoutMs(anchor)
    if (anchor.closed || anchor.stale || timeoutMs <= 0) return
    const delayMs = customDelayMs !== null ? customDelayMs : timeoutMs
    anchor.watchdogDueAt = now() + delayMs
    anchor.heartbeatTimer = setTimeout(() => {
      anchor.heartbeatTimer = null
      evaluateAnchorWatchdog(anchor, true)
    }, delayMs)
    if (anchor.heartbeatTimer.unref) anchor.heartbeatTimer.unref()
  }

  function tripAnchorWatchdog (anchor) {
    if (!anchor || anchor.closed || anchor.stale) return
    anchor.stale = true
    const t = now()
    const hbAgeMs = anchor.lastHeartbeatAt > 0 ? Math.max(0, Math.round(t - anchor.lastHeartbeatAt)) : 0
    const dur = anchor.openedAt > 0 ? t - anchor.openedAt : t - anchor.startedAt
    recordDiagnostic(anchor.gatewayId, anchor.dhtEntry, 'keepalive_watchdog', 'streaming', 'HEARTBEAT_TIMEOUT', anchor.reusedRoute, dur, {
      routeGen: anchor.routeGen,
      hbAgeMs,
      reason: 'heartbeat_timeout'
    })
    const map = anchor.dhtEntry && getRoutesMap(anchor.dhtEntry.dht)
    const route = map ? map.get(anchor.targetKeyHex) : null
    if (route && (anchor.routeGen === null || route._hermesRouteGen === anchor.routeGen)) {
      route._hermesStale = true
      route._hermesStaleReason = 'heartbeat_timeout'
    }
    evictRoute(
      anchor.dhtEntry,
      anchor.targetKeyHex,
      anchor.routeGen,
      anchor.routeSocket,
      'heartbeat_timeout',
      anchor.gatewayId,
      { closeMatchingAnchors: false, errorCode: 'HEARTBEAT_TIMEOUT' }
    )
    closeAnchor(anchor, { recordClose: false, graceful: false, keepKeyPair: false })
  }

  function startAnchor ({ gatewayId, dhtEntry, targetBuf, targetKeyHex, keyPair, rapidDrops = 0 }) {
    if (closed || suspended || desiredSuspended || !dhtEntry || dhtEntry.destroyed || !keyPair ||
      unsupportedKeepalive.get(gatewayId) === targetKeyHex ||
      dhtEntry.establishments.has(targetKeyHex)) {
      zeroizeKeyPair(keyPair)
      return
    }
    const anchorable = getAnchorableRoute(dhtEntry, targetBuf, targetKeyHex)
    if (!anchorable) { zeroizeKeyPair(keyPair); return }
    const cachedSocket = anchorable.hyperRoute.socket || null
    const anchor = {
      gatewayId, dhtEntry, dhtGen: dhtEntry.dhtGen, targetBuf, targetKeyHex, keyPair, rapidDrops,
      routeGen: anchorable.routeGen, routeSocket: cachedSocket, holepunchCalled: false,
      udx: null, udxOpened: false, opened: false, closed: false, stale: false, hadError: false,
      phase: 'connect', startedAt: now(), openedAt: 0, lastHeartbeatAt: 0, observedIntervalMs: 0,
      watchdogDueAt: 0, freezeGraceUsed: false, freezeGraceUntil: 0, heartbeatCount: 0,
      reusedRoute: false, openTimer: null, heartbeatTimer: null, parser: null
    }
    anchors.set(gatewayId, anchor)

    const onUnsupported = (code, graceful = true) => {
      if (anchor.closed) return
      unsupportedKeepalive.set(gatewayId, targetKeyHex)
      const { reusedRoute, startedAt, routeGen } = anchor
      closeAnchor(anchor, { graceful })
      recordDiagnostic(gatewayId, dhtEntry, 'keepalive_unsupported', 'http_status', code, reusedRoute, now() - startedAt, { routeGen })
    }

    const onDrop = (code, { graceful = false, retry = true } = {}) => {
      if (anchor.closed) return
      const nextDrops = now() - anchor.openedAt > 5000 ? 0 : anchor.rapidDrops + 1
      const willRetry = Boolean(
        retry && anchor.opened && !anchor.stale && nextDrops <= 2 &&
        !closed && !suspended && !desiredSuspended &&
        unsupportedKeepalive.get(gatewayId) !== targetKeyHex && !dhtEntry.destroyed &&
        !dhtEntry.establishments.has(targetKeyHex) &&
        getAnchorableRoute(dhtEntry, targetBuf, targetKeyHex)
      )
      const kp = willRetry ? anchor.keyPair : null
      closeAnchor(anchor, { recordClose: true, closeCode: code, graceful, keepKeyPair: willRetry })
      if (willRetry) startAnchor({ gatewayId, dhtEntry, targetBuf, targetKeyHex, keyPair: kp, rapidDrops: nextDrops })
    }

    anchor.openTimer = setTimeout(() => {
      if (!anchor.closed && !anchor.opened) onDrop('TIMEOUT', { retry: false })
    }, keepaliveOpenTimeoutMs)
    if (anchor.openTimer.unref) anchor.openTimer.unref()

    const holepunch = (remoteFirewall, localFirewall) => {
      anchor.holepunchCalled = true
      anchor.phase = (remoteFirewall >= FIREWALL_RANDOM || localFirewall >= FIREWALL_RANDOM) ? 'random_punch' : 'holepunch'
      return false
    }

    let udx
    try {
      udx = connectDht(dhtEntry, { anchor, isAnchor: true }, targetBuf, { keyPair, pool: null, reusableSocket: true, holepunch })
    } catch (err) {
      return onDrop(extractDiagnosticErrorCode(err, classifyDialError(err)), { retry: false })
    }
    anchor.udx = udx
    if (anchor.closed) { try { udx.destroy() } catch {} return }

    udx.once('open', () => {
      if (anchor.closed || anchor.udx !== udx) return
      anchor.udxOpened = true
      anchor.phase = 'http_status'
      const rawSocket = udx.rawStream && udx.rawStream.socket
      anchor.reusedRoute = Boolean(!anchor.holepunchCalled && cachedSocket && (rawSocket ? rawSocket === cachedSocket : true))
      anchor.parser = createKeepaliveResponseParser({
        onHeartbeat () {
          if (anchor.closed || anchor.stale) return
          const t = now()
          const overdueOrFrozen = anchor.freezeGraceUsed || (anchor.watchdogDueAt > 0 && t >= anchor.watchdogDueAt)
          if (!overdueOrFrozen && anchor.lastHeartbeatAt > 0) {
            const gap = t - anchor.lastHeartbeatAt
            if (gap > 0 && gap <= 65000) {
              anchor.observedIntervalMs = anchor.observedIntervalMs > 0
                ? Math.round((anchor.observedIntervalMs * 2 + gap) / 3)
                : gap
            }
          }
          anchor.lastHeartbeatAt = t
          anchor.freezeGraceUsed = false
          anchor.freezeGraceUntil = 0
          anchor.heartbeatCount += 1
          armAnchorWatchdog(anchor)
          if (!anchor.opened) {
            if (anchor.openTimer) { clearTimeout(anchor.openTimer); anchor.openTimer = null }
            anchor.opened = true
            anchor.openedAt = t
            anchor.phase = 'streaming'
            recordDiagnostic(gatewayId, dhtEntry, 'keepalive_open', 'streaming', null, anchor.reusedRoute, t - anchor.startedAt, {
              routeGen: anchor.routeGen
            })
          }
        },
        onUnsupported: (code) => onUnsupported(code, true),
        onRetryable: (code) => onDrop(code, { graceful: true, retry: false }),
        onEnd: (code) => onDrop(code, { graceful: true })
      })
      try {
        udx.write(KEEPALIVE_REQUEST_BYTES)
      } catch (err) {
        anchor.hadError = true
        onDrop(extractDiagnosticErrorCode(err, classifyDialError(err)), { retry: false })
      }
    })

    udx.on('data', (chunk) => { if (!anchor.closed && anchor.udx === udx && anchor.parser) anchor.parser.push(chunk) })
    udx.on('end', () => {
      if (anchor.closed || anchor.udx !== udx || !anchor.udxOpened) return
      if (anchor.parser && anchor.parser.headersDone && !anchor.parser.sawHeartbeat) onUnsupported('NO_HEARTBEAT', true)
      else onDrop('EOF', { graceful: true })
    })
    udx.on('error', (err) => {
      if (anchor.closed || anchor.udx !== udx) return
      anchor.hadError = true
      onDrop(extractDiagnosticErrorCode(err, classifyDialError(err)))
    })
    udx.on('close', () => {
      if (anchor.closed || anchor.udx !== udx) return
      if (!anchor.udxOpened) onDrop('PEER_CONNECTION_FAILED', { retry: false })
      else if (!anchor.hadError && anchor.parser && anchor.parser.headersDone && !anchor.parser.sawHeartbeat) onUnsupported('NO_HEARTBEAT', false)
      else onDrop('CLOSED')
    })
  }

  function ensureKeepaliveAnchorFromOpen (entry, keyPair, normalSocket, publishedRouteGen = null) {
    if (!entry.keepalive || !entry.gatewayId || !keyPair || closed || suspended || desiredSuspended ||
      !entry.dhtEntry || entry.dhtEntry.destroyed ||
      unsupportedKeepalive.get(entry.gatewayId) === entry.targetKeyHex ||
      entry.dhtEntry.establishments.has(entry.targetKeyHex)) {
      zeroizeKeyPair(keyPair)
      return
    }
    const existing = anchors.get(entry.gatewayId)
    const anchorable = getAnchorableRoute(entry.dhtEntry, entry.targetBuf, entry.targetKeyHex)
    if (!anchorable) {
      if (existing && !existing.closed && normalSocket && normalSocket === entry.dhtEntry.dht.socket) {
        closeAnchor(existing, { recordClose: existing.opened, closeCode: 'REPLACED', closeReason: 'non_pooled_route', graceful: existing.opened })
      }
      zeroizeKeyPair(keyPair)
      return
    }
    const effectiveRouteGen = publishedRouteGen !== null ? publishedRouteGen : anchorable.routeGen
    if (existing && !existing.closed) {
      const anchorSock = (existing.udx && existing.udx.rawStream && existing.udx.rawStream.socket) || existing.routeSocket
      const routeGenMatches = effectiveRouteGen !== null && existing.routeGen !== null
        ? existing.routeGen === effectiveRouteGen
        : true
      const socketMatches = !normalSocket ? !anchorSock : (!anchorSock || anchorSock === normalSocket)
      if (
        existing.targetKeyHex === entry.targetKeyHex &&
        existing.dhtEntry === entry.dhtEntry &&
        existing.dhtGen === entry.dhtEntry.dhtGen &&
        !existing.stale &&
        routeGenMatches &&
        socketMatches
      ) {
        zeroizeKeyPair(keyPair)
        return
      }
      closeAnchor(existing, { recordClose: existing.opened, closeCode: 'REPLACED', closeReason: 'route_changed', graceful: existing.opened })
    }
    startAnchor({
      gatewayId: entry.gatewayId,
      dhtEntry: entry.dhtEntry,
      targetBuf: b4a.from(entry.targetBuf),
      targetKeyHex: entry.targetKeyHex,
      keyPair
    })
  }

  function cancelPendingAnchor (gatewayId) {
    const pending = pendingAnchors.get(gatewayId)
    if (!pending) return
    pending.cancelled = true
    pendingAnchors.delete(gatewayId)
    zeroizeKeyPair(pending.keyPair)
    pending.keyPair = null
  }

  function closeGatewayAnchor (gatewayId, closeReason = null) {
    cancelPendingAnchor(gatewayId)
    unsupportedKeepalive.delete(gatewayId)
    const anchor = anchors.get(gatewayId)
    if (anchor) closeAnchor(anchor, { recordClose: anchor.opened, closeCode: 'GATEWAY_CLOSED', closeReason })
  }

  function suspendAllAnchors () {
    for (const gid of [...pendingAnchors.keys()]) cancelPendingAnchor(gid)
    for (const anchor of [...anchors.values()]) closeAnchor(anchor, { recordClose: anchor.opened, closeCode: 'SUSPENDED', closeReason: 'suspend' })
  }

  function failPendingDialsForSuspend (dhtEntry) {
    clearDhtCooldownTimer(dhtEntry)
    clearDhtBootstrapTimer(dhtEntry)
    dhtEntry.bootstrapWaiters.length = 0
    dhtEntry.dialQueue.length = 0
    dhtEntry.randomPunchInFlight = null
    for (const est of dhtEntry.establishments.values()) {
      est.settled = true
      est.followers.length = 0
      est.leader = null
    }
    dhtEntry.establishments.clear()
    dhtEntry.targetHashToKey.clear()
    dhtEntry.dhtGen = ++nextDhtGen
    const pending = []
    for (const entry of streams.values()) {
      if (entry.dhtEntry === dhtEntry && !entry.opened && !entry.closed) pending.push(entry)
    }
    for (const entry of pending) {
      recordDiagnostic(entry.gatewayId, dhtEntry, 'dial_error', entry.phase, 'SUSPENDED', false, now() - entry.startedAt, {
        focused: entry.focused, sid: entry.streamId, bootWaitMs: consumeBootWaitMs(entry)
      })
      destroyStreamEntry(entry.streamId, { sendResetFrame: false, reschedule: false })
      sendOpenError(entry, 'SUSPENDED', 'P2P runtime is suspended')
    }
  }

  function scheduleNextDial (dhtEntry) {
    if (!dhtEntry || dhtEntry.destroyed || closed) return
    clearDhtCooldownTimer(dhtEntry)

    if (suspended || desiredSuspended) {
      suspendAllAnchors()
      failPendingDialsForSuspend(dhtEntry)
      return
    }

    const pending = dhtEntry.dialQueue.filter((c) => !c.closed && !c.opened)
    if (pending.length === 0) { dhtEntry.dialQueue = []; return }

    const currentNow = now()
    const interval = getDhtRandomPunchInterval(dhtEntry)
    const minBudget = getMinRetryBudgetMs(interval)
    const punchReadyAt = currentNow + getRandomPunchWaitMs(dhtEntry)
    const punchBusy = Boolean(dhtEntry.randomPunchInFlight)

    const focusedPending = []
    const otherPending = []
    for (const candidate of pending) {
      if (isEntryFocused(dhtEntry, candidate)) focusedPending.push(candidate)
      else otherPending.push(candidate)
    }
    const ordered = focusedPending.concat(otherPending)

    const ready = []
    const remaining = []
    const expired = []
    const expiredSet = new Set()
    let readyFocusedRandom = false

    for (const candidate of ordered) {
      if (candidate.closed || candidate.opened) continue
      const candidateFocused = isEntryFocused(dhtEntry, candidate)
      let focusedContender = null
      if (candidateFocused && candidate.waitForFocused) {
        candidate.waitForFocused = false
        candidate.retryAt = 0
      } else if (!candidateFocused && (candidate.waitForFocused || candidate.waitForPunchCooldown)) {
        focusedContender = findFocusedContender(dhtEntry, candidate, expiredSet)
        if (candidate.waitForFocused && !focusedContender) {
          candidate.waitForFocused = false
          candidate.retryAt = 0
        }
      }

      const expirationReadyAt = candidate.waitForFocused
        ? Math.max(candidate.waitForPunchCooldown ? punchReadyAt : currentNow, currentNow)
        : (candidate.waitForPunchCooldown ? Math.max(candidate.retryAt, punchReadyAt) : candidate.retryAt)
      if (candidate.lastPunchError && expirationReadyAt >= candidate.deadlineAt - minBudget) {
        expiredSet.add(candidate)
        expired.push(candidate)
        continue
      }

      const candidateReadyAt = candidate.waitForPunchCooldown
        ? Math.max(candidate.retryAt, punchReadyAt)
        : candidate.retryAt
      const blockedByFocused = !candidateFocused && candidate.waitForPunchCooldown && (
        readyFocusedRandom || Boolean(focusedContender)
      )
      if ((!candidate.waitForPunchCooldown || !punchBusy) && !blockedByFocused && candidateReadyAt <= currentNow) {
        if (candidateFocused && candidate.waitForPunchCooldown) readyFocusedRandom = true
        ready.push(candidate)
        continue
      }
      remaining.push(candidate)
    }
    dhtEntry.dialQueue = remaining

    for (const candidate of expired) {
      if (candidate.closed || candidate.opened) continue
      const lastErr = candidate.lastPunchError
      failOpenEntry(candidate, lastErr.code, lastErr.message, candidate.lastPunchDiagCode || lastErr.code)
    }

    if (dhtEntry.destroyed || closed) return

    for (const candidate of ready) {
      if (candidate.closed || candidate.opened) continue
      if (candidate.queuedAt > 0) {
        candidate.totalQueueWaitMs += Math.max(0, now() - candidate.queuedAt)
        candidate.queuedAt = 0
      }
      startConnectAttempt(candidate)
    }

    // Arm a single timer for the earliest remaining queued retry on this DHT.
    if (dhtEntry.dialQueue.length > 0 && !dhtEntry.destroyed && !closed && !dhtEntry.cooldownTimer) {
      const timerNow = now()
      const timerPunchReadyAt = timerNow + getRandomPunchWaitMs(dhtEntry)
      const timerPunchBusy = Boolean(dhtEntry.randomPunchInFlight)
      let earliestReadyAt = Infinity
      for (const candidate of dhtEntry.dialQueue) {
        if (candidate.closed || candidate.opened) continue
        if (candidate.waitForPunchCooldown && timerPunchBusy) continue
        let readyAt = candidate.waitForPunchCooldown ? Math.max(candidate.retryAt, timerPunchReadyAt) : candidate.retryAt
        if (!isEntryFocused(dhtEntry, candidate) && candidate.waitForPunchCooldown) {
          const contender = findFocusedContender(dhtEntry, candidate)
          if (contender) {
            if (dhtEntry.randomPunchInFlight === contender || (contender.waitForPunchCooldown && dhtEntry.dialQueue.includes(contender))) continue
            readyAt = Math.max(readyAt, getFocusedYieldUntilAt(dhtEntry, contender))
          }
        }
        if (readyAt < earliestReadyAt) earliestReadyAt = readyAt
      }
      if (Number.isFinite(earliestReadyAt)) {
        const delay = Math.max(10, Math.ceil(earliestReadyAt - timerNow))
        dhtEntry.cooldownTimer = setTimeout(() => {
          dhtEntry.cooldownTimer = null
          scheduleNextDial(dhtEntry)
        }, delay)
        if (dhtEntry.cooldownTimer.unref) dhtEntry.cooldownTimer.unref()
      }
    }
  }

  function startConnectAttempt (entry) {
    if (entry.closed || entry.opened) return
    const dhtEntry = entry.dhtEntry
    const dht = dhtEntry.dht

    let attemptSettled = false
    let requeueBeforePunch = false
    let restartOnFreshRoute = false
    let abortCause = null
    let queueOwner = null
    let yieldUntilAt = 0
    let holepunchCalled = false

    entry.retryAt = 0
    entry.waitForPunchCooldown = false
    entry.waitForFocused = false
    rememberTargetHash(dhtEntry, entry.targetBuf, entry.targetKeyHex)
    const existingRoute = checkAndEvictStaleRoute(dhtEntry, entry.targetBuf, entry.targetKeyHex, entry.gatewayId)
    // Claim or join single-flight establishment AFTER the final stale-route check (codex #1),
    // sharing cold fresh punches while exempting rc.3 targets confirmed without reusableSocket.
    const activeEst = dhtEntry.establishments.get(entry.targetKeyHex)
    if (activeEst && !activeEst.settled && activeEst.dhtGen === dhtEntry.dhtGen) {
      if (activeEst.leader !== entry) {
        joinEstablishment(dhtEntry, entry, activeEst)
        return
      }
    } else if (!existingRoute && !dhtEntry.nonReusableTargets.has(entry.targetKeyHex)) {
      const est = {
        targetKeyHex: entry.targetKeyHex, dhtEntry, dhtGen: dhtEntry.dhtGen, failedRouteGen: null,
        leader: entry, focused: isEntryFocused(dhtEntry, entry), followers: [], settled: false, routePublished: false
      }
      dhtEntry.establishments.set(entry.targetKeyHex, est)
      entry.establishment = est
      entry.isEstablishmentLeader = true
    }

    entry.attemptStartedAt = now()
    entry.abortCurrentAttempt = () => { attemptSettled = true }
    const useReusable = shouldReuseSocket(dht, entry.targetBuf)
    const cachedRoute = useReusable ? existingRoute : null
    if (cachedRoute && getRoutesMap(dht)) ensureRouteMeta(dhtEntry, entry.targetKeyHex, cachedRoute, entry.gatewayId)
    const cachedSocket = cachedRoute ? cachedRoute.socket : null
    const cachedRouteGen = cachedRoute && typeof cachedRoute._hermesRouteGen === 'number' ? cachedRoute._hermesRouteGen : null
    entry.cachedRouteGen = cachedRouteGen
    entry.cachedSocket = cachedSocket
    entry.probingRouteGen = null
    entry.phase = 'connect'

    const handleAttemptFailure = (classified, rawErr = null) => {
      if (attemptSettled || entry.closed || entry.opened) return
      attemptSettled = true
      entry.abortCurrentAttempt = null
      entry.probingRouteGen = null
      const diagCode = extractDiagnosticErrorCode(rawErr, classified)
      const released = releaseRandomPunch(dhtEntry, entry)
      const wasFocused = isEntryFocused(dhtEntry, entry)

      const failedUdx = entry.udx
      entry.udx = null
      try { failedUdx?.destroy() } catch {}

      if (!suspended && !desiredSuspended) {
        if (restartOnFreshRoute && entry.routeRestarts < MAX_ROUTE_RESTARTS) {
          const freshRoute = getRoutesMap(dht)?.get(entry.targetKeyHex)
          if (freshRoute && !freshRoute._hermesStale) {
            entry.routeRestarts += 1
            startConnectAttempt(entry)
            return
          }
        }

        if (requeueBeforePunch) {
          const t = now(); const localWait = getRandomPunchWaitMs(dhtEntry)
          const isFocus = abortCause === 'focused_priority'
          const retryAt = isFocus ? Math.max(t + localWait, yieldUntilAt) : (t + localWait)
          if (queueDialRetry(entry, { abortCause: abortCause || 'queue_contention', waitForPunchCooldown: true, waitForFocused: isFocus }, retryAt, isFocus ? (t + localWait) : retryAt, classified, diagCode, { owner: queueOwner })) return
        } else if (isPunchRetryableCode(classified.code)) {
          const plan = classifyRetryPlan(dhtEntry, entry, classified.code)
          const retryAt = now() + plan.delayMs
          if (queueDialRetry(entry, plan, retryAt, retryAt, classified, diagCode, { incRetries: true })) return
        }
      }

      failOpenEntry(entry, classified.code, classified.message, diagCode, {
        abortCause: abortCause || entry.lastAbortCause,
        queueOwner
      })
      if ((released || wasFocused) && !dhtEntry.destroyed && !closed) scheduleNextDial(dhtEntry)
    }

    const holepunch = (remoteFirewall, localFirewall) => {
      if (attemptSettled || entry.closed || entry.opened || suspended || desiredSuspended) return false
      holepunchCalled = true
      entry.localNat = firewallLabel(localFirewall)
      entry.remoteNat = firewallLabel(remoteFirewall)
      const curRoute = getRoutesMap(dht)?.get(entry.targetKeyHex) || null
      if (curRoute && !curRoute._hermesStale && typeof curRoute._hermesRouteGen === 'number' && curRoute._hermesRouteGen !== cachedRouteGen && entry.routeRestarts < MAX_ROUTE_RESTARTS) {
        restartOnFreshRoute = true
        return false
      }
      const needsRandomPunch = remoteFirewall >= FIREWALL_RANDOM || localFirewall >= FIREWALL_RANDOM
      entry.phase = needsRandomPunch ? 'random_punch' : 'holepunch'
      if (!needsRandomPunch || dhtEntry.randomPunchInFlight === entry) return true
      const focusedContender = !isEntryFocused(dhtEntry, entry) ? findFocusedContender(dhtEntry, entry) : null
      if (focusedContender) {
        requeueBeforePunch = true; abortCause = 'focused_priority'; queueOwner = focusedContender.gatewayId || null
        yieldUntilAt = getFocusedYieldUntilAt(dhtEntry, focusedContender)
        return false
      }
      if (dhtEntry.randomPunchInFlight !== null) {
        requeueBeforePunch = true; abortCause = 'queue_contention'; queueOwner = dhtEntry.randomPunchInFlight.gatewayId || null
        return false
      }
      if (getRandomPunchWaitMs(dhtEntry) > 0) {
        requeueBeforePunch = true; abortCause = 'local_cooldown'
        return false
      }
      dhtEntry.randomPunchInFlight = entry
      return true
    }

    let udx
    try {
      udx = connectDht(dhtEntry, { entry, isAnchor: false }, entry.targetBuf, {
        keyPair: entry.keyPair,
        pool: null,
        reusableSocket: useReusable,
        holepunch
      })
    } catch (err) {
      handleAttemptFailure(classifyDialError(err), err)
      return
    }

    entry.udx = udx

    udx.once('open', () => {
      if (attemptSettled || entry.closed || entry.udx !== udx) return
      attemptSettled = true
      entry.abortCurrentAttempt = null
      entry.probingRouteGen = null
      entry.opened = true
      entry.phase = 'open'
      entry.lastPunchError = null
      entry.lastPunchDiagCode = null
      const wasFocused = isEntryFocused(dhtEntry, entry)
      if (udx.rawStream) dhtEntry.rawStreamToCaller.set(udx.rawStream, { entry, isAnchor: false })
      const rawSocket = udx.rawStream && udx.rawStream.socket
      const reusedRoute = Boolean(!holepunchCalled && cachedRoute && (rawSocket ? rawSocket === cachedSocket : true))
      const curRoute = getRoutesMap(dht)?.get(entry.targetKeyHex) || null
      const dialRouteGen = curRoute && (!rawSocket || curRoute.socket === rawSocket) && typeof curRoute._hermesRouteGen === 'number'
        ? curRoute._hermesRouteGen
        : (reusedRoute ? cachedRouteGen : null)
      recordDiagnostic(entry.gatewayId, dhtEntry, 'dial_ok', 'open', null, reusedRoute, now() - entry.startedAt, entryDiagExtra(entry, {
        abortCause: null,
        routeGen: dialRouteGen
      }))
      if (entry.openTimer) {
        clearTimeout(entry.openTimer)
        entry.openTimer = null
      }
      const released = releaseRandomPunch(dhtEntry, entry)
      sendControl({
        op: 'opened',
        proto: IPC_PROTOCOL_VERSION,
        req_id: entry.reqId,
        stream_id: entry.streamId,
        remote_key: udx.remotePublicKey ? b4a.toString(udx.remotePublicKey, 'hex') : entry.targetKeyHex
      })

      // Clear leader refs immediately before microtask so destroyStreamEntry cannot double-promote (agy #8).
      const leaderEst = entry.isEstablishmentLeader ? entry.establishment : null
      entry.establishment = null
      entry.isEstablishmentLeader = false
      const wantsAnchor = Boolean(
        entry.keepalive && entry.gatewayId && entry.keyPair && !suspended && !desiredSuspended && !closed
      )
      let anchorKeyPair = null
      let anchorToken = null
      if (wantsAnchor) {
        anchorKeyPair = entry.keyPair
        entry.keyPair = null
        cancelPendingAnchor(entry.gatewayId)
        anchorToken = { cancelled: false, keyPair: anchorKeyPair }
        pendingAnchors.set(entry.gatewayId, anchorToken)
      } else {
        zeroizeEntryKeyPair(entry)
      }

      if (leaderEst || anchorToken) {
        const normalSocket = rawSocket || null
        queueMicrotask(() => {
          const published = !dhtEntry.destroyed
            ? (getRoutesMap(dhtEntry.dht)?.get(entry.targetKeyHex) || getCachedRoute(dhtEntry.dht, entry.targetBuf))
            : null
          if (published) ensureRouteMeta(dhtEntry, entry.targetKeyHex, published, entry.gatewayId)
          else if (leaderEst && !entry.closed && !dhtEntry.destroyed && !leaderEst.settled && !leaderEst.routePublished && !closed && !suspended && !desiredSuspended) {
            addBoundedSet(dhtEntry.nonReusableTargets, entry.targetKeyHex, MAX_TARGET_GATEWAYS)
          }
          const publishedRouteGen = published && typeof published._hermesRouteGen === 'number' ? published._hermesRouteGen : null
          if (leaderEst && !leaderEst.settled) settleEstablishmentOnOpen(leaderEst, entry)
          if (anchorToken) {
            if (pendingAnchors.get(entry.gatewayId) === anchorToken) pendingAnchors.delete(entry.gatewayId)
            if (anchorToken.cancelled) zeroizeKeyPair(anchorKeyPair)
            else ensureKeepaliveAnchorFromOpen(entry, anchorKeyPair, normalSocket, publishedRouteGen)
          }
        })
      }

      if ((released || wasFocused) && !dhtEntry.destroyed && !closed) scheduleNextDial(dhtEntry)
    })

    udx.on('data', (chunk) => {
      if (entry.udx !== udx) return
      enqueueFromUdx(entry, chunk)
    })

    udx.on('drain', () => {
      if (entry.closed || entry.udx !== udx) return
      if (entry.txBufferedBytes > 0) {
        globalBufferedBytes = Math.max(0, globalBufferedBytes - entry.txBufferedBytes)
        entry.txBufferedBytes = 0
      }
      entry.udxWritePaused = false
      maybeGrantHostWindow(entry)
      flushDeferredHostWindows()
    })

    udx.on('finish', () => {
      if (entry.closed || entry.udx !== udx) return
      entry.udxWriteFinished = true
      if (entry.txBufferedBytes > 0) {
        globalBufferedBytes = Math.max(0, globalBufferedBytes - entry.txBufferedBytes)
        entry.txBufferedBytes = 0
      }
      entry.udxWritePaused = false
      maybeCleanupCleanStream(entry)
      flushDeferredHostWindows()
    })

    udx.on('end', () => {
      if (entry.closed || entry.udx !== udx) return
      entry.udxEnded = true
      if (entry.outboundQueue.length === 0 && !entry.eofSentToHost) {
        entry.eofSentToHost = true
        writeIpc(encodeEof(entry.streamId))
        maybeCleanupCleanStream(entry)
      }
    })

    udx.on('error', (err) => {
      if (entry.closed || entry.udx !== udx) return
      if (!entry.opened) handleAttemptFailure(classifyDialError(err), err)
      else destroyStreamEntry(entry.streamId, { sendResetFrame: true, reason: sanitiseErrorMessage(err) })
    })

    udx.on('close', () => {
      if (entry.closed || entry.udx !== udx) return
      if (!entry.opened) {
        handleAttemptFailure({ code: 'PEER_CONNECTION_FAILED', message: 'connection closed before handshake completed' }, null)
        return
      }
      const hadUnflushedTx = !entry.udxWriteFinished && entry.txBufferedBytes > 0
      entry.udxClosed = true
      entry.udxWriteFinished = true
      if (entry.txBufferedBytes > 0) {
        globalBufferedBytes = Math.max(0, globalBufferedBytes - entry.txBufferedBytes)
        entry.txBufferedBytes = 0
      }
      entry.udxWritePaused = false
      if (!entry.udxEnded) {
        destroyStreamEntry(entry.streamId, { sendResetFrame: true, reason: 'peer closed stream abruptly' })
      } else if (hadUnflushedTx) {
        destroyStreamEntry(entry.streamId, { sendResetFrame: true, reason: 'peer closed stream before writes finished' })
      } else {
        maybeCleanupCleanStream(entry)
        flushDeferredHostWindows()
      }
    })
  }

  function handleOpen (msg) {
    const reqId = Number(msg.req_id || 0)
    const streamId = Number(msg.stream_id || 0) >>> 0
    const gatewayId = typeof msg.gateway_id === 'string' ? msg.gateway_id : ''
    const targetKeyHex = msg.target_key
    const deviceSeedHex = msg.device_seed
    const timeoutMs = Math.max(500, Math.min(120000, Number(msg.timeout_ms || 15000)))
    const hasExplicitBootstrap = msg.bootstrap !== undefined && msg.bootstrap !== null

    const failOpen = (code, message) => {
      sendControl({ op: 'open_error', proto: IPC_PROTOCOL_VERSION, req_id: reqId, stream_id: streamId, code, message })
    }

    if (streamId === 0 || streams.has(streamId)) return failOpen('INVALID_ARGS', 'invalid or duplicate stream_id')
    if (!isHex64(targetKeyHex) || !isHex64(deviceSeedHex)) return failOpen('INVALID_ARGS', 'target_key and device_seed must be 64 lowercase hex chars')
    if (hasExplicitBootstrap && !validateBootstrapList(msg.bootstrap)) return failOpen('INVALID_ARGS', 'invalid explicit bootstrap list')
    if (streams.size >= MAX_CONCURRENT_STREAMS) return failOpen('BUFFER_LIMIT', 'maximum concurrent P2P streams exceeded')
    if (globalBufferedBytes >= GLOBAL_WORKLET_BUFFER_CAP) return failOpen('BUFFER_LIMIT', 'worklet global buffer cap (8 MiB) reached')
    if (suspended || desiredSuspended) return failOpen('SUSPENDED', 'P2P runtime is suspended')

    let keyPair
    const seedBuf = b4a.from(deviceSeedHex, 'hex')
    try {
      keyPair = DHT.keyPair(seedBuf)
    } catch (err) {
      return failOpen('INVALID_ARGS', sanitiseErrorMessage(err))
    } finally {
      seedBuf.fill(0)
    }

    const targetBuf = b4a.from(targetKeyHex, 'hex')
    const dhtEntry = getOrCreateDht(hasExplicitBootstrap ? msg.bootstrap : null)
    const focused = msg.focused === true
    // Ephemeral probes, `invite:` redemptions, and non-hex IDs must not pollute targetGateways or hijack focusedGatewayId.
    const isPersistentGateway = Boolean(
      gatewayId && !gatewayId.startsWith('p2p-probe-') && !gatewayId.startsWith('invite:') && gatewayIdPrefix(gatewayId)
    )
    const prevFocusedGatewayId = dhtEntry.focusedGatewayId
    if (isPersistentGateway) {
      setBoundedMap(dhtEntry.targetGateways, targetKeyHex, gatewayId, MAX_TARGET_GATEWAYS)
      if (focused) dhtEntry.focusedGatewayId = gatewayId
      else if (msg.focused === false && dhtEntry.focusedGatewayId === gatewayId) dhtEntry.focusedGatewayId = null
    }
    const focusChanged = dhtEntry.focusedGatewayId !== prevFocusedGatewayId

    const startedAt = now()
    const entry = {
      streamId, reqId, gatewayId, dhtEntry, targetBuf, targetKeyHex, keyPair,
      udx: null, opened: false, closed: false, keepalive: msg.keepalive === true, focused,
      startedAt, attemptStartedAt: startedAt, phase: 'init', deadlineAt: startedAt + timeoutMs,
      bootWaitMs: null,
      punchRetries: 0, routeRestarts: 0, retryAt: 0, queuedAt: 0, totalQueueWaitMs: 0,
      waitForPunchCooldown: false, waitForFocused: false, lastAbortCause: null,
      localNat: null, remoteNat: null, cachedRouteGen: null, cachedSocket: null, probingRouteGen: null,
      abortCurrentAttempt: null, establishment: null, isEstablishmentLeader: false,
      lastPunchError: null, lastPunchDiagCode: null,
      sendCredit: INITIAL_STREAM_WINDOW, unackedFromHost: 0, udxWritePaused: false,
      outboundQueue: [], queuedBytes: 0, txBufferedBytes: 0, udxPaused: false,
      udxEnded: false, eofSentToHost: false, hostEofReceived: false, udxWriteFinished: false,
      udxClosed: false, lateHostDataDropped: false, openTimer: null
    }
    streams.set(streamId, entry)

    entry.openTimer = setTimeout(() => {
      if (entry.opened || entry.closed) return
      if (entry.udx === null && entry.lastPunchError) {
        failOpenEntry(entry, entry.lastPunchError.code, entry.lastPunchError.message, entry.lastPunchDiagCode)
      } else if (entry.udx === null && entry.waitForPunchCooldown && getRandomPunchWaitMs(dhtEntry) > 0) {
        failOpenEntry(entry, 'HOLEPUNCH_ABORTED', 'P2P connection timed out waiting for holepunch cooldown')
      } else {
        failOpenEntry(entry, 'TIMEOUT', 'P2P connection timed out')
      }
    }, timeoutMs)
    if (entry.openTimer.unref) entry.openTimer.unref()

    if (!dhtEntry.bootstrapDone) {
      const remaining = (dhtEntry.dht?.bootstrapped === true || bootstrapWaitMs <= 0)
        ? 0
        : (bootstrapWaitMs - Math.max(0, startedAt - dhtEntry.createdAt))
      if (remaining > 0) {
        entry.phase = 'bootstrap'
        dhtEntry.bootstrapWaiters.push(entry)
        if (!dhtEntry.bootstrapTimer) {
          dhtEntry.bootstrapTimer = setTimeout(() => {
            dhtEntry.bootstrapTimer = null
            finishBootstrapWait(dhtEntry)
          }, Math.max(1, Math.ceil(remaining)))
          dhtEntry.bootstrapTimer.unref?.()
        }
      } else {
        finishBootstrapWait(dhtEntry)
      }
    }
    if (entry.phase !== 'bootstrap' && !entry.closed) startConnectAttempt(entry)
    if (focusChanged && dhtEntry.dialQueue.length > 0 && !dhtEntry.destroyed && !closed) {
      queueMicrotask(() => { if (!dhtEntry.destroyed && !closed) scheduleNextDial(dhtEntry) })
    }
  }

  function emitLifecycleAck (targetSuspended, reqId) {
    if (closed) return
    sendControl({
      op: targetSuspended ? 'suspended' : 'resumed',
      proto: IPC_PROTOCOL_VERSION,
      ...(reqId !== null ? { req_id: reqId } : {})
    })
  }

  function enqueueLifecycle (targetSuspended, { emitAck = true, reqId = null, reason = null } = {}) {
    if (closed) return Promise.resolve()
    desiredSuspended = targetSuspended
    lifecycleDirty = true
    if (emitAck) {
      const superseded = pendingIpc
      pendingIpc = { targetSuspended, reqId, reason }
      if (superseded) emitLifecycleAck(superseded.targetSuspended, superseded.reqId)
    }
    if (lifecycleLoop) return lifecycleLoop
    lifecycleLoop = (async () => {
      try {
        while (!closed && (lifecycleDirty || pendingIpc !== null)) {
          const activeIpc = pendingIpc
          const target = activeIpc ? activeIpc.targetSuspended : desiredSuspended
          lifecycleDirty = target !== desiredSuspended
          const prevSuspended = suspended
          suspended = target
          if (target !== prevSuspended || activeIpc) {
            recordDiagnostic('', null, target ? 'suspend' : 'resume', 'lifecycle', null, null, 0, {
              reason: (activeIpc && activeIpc.reason) || (activeIpc ? 'ipc' : 'native')
            })
          }
          if (target) {
            // Evict cached routes BEFORE closing anchors/streams so pooled sockets drop reusable & close cleanly (agy #3).
            for (const entry of dhtPool.values()) {
              if (entry.destroyed) continue
              const map = getRoutesMap(entry.dht)
              if (map) {
                for (const [keyHex, route] of [...map.entries()]) {
                  evictRoute(entry, keyHex, typeof route?._hermesRouteGen === 'number' ? route._hermesRouteGen : null, route?.socket || null, 'suspend', route?._hermesGw || '', { closeMatchingAnchors: false })
                }
              }
            }
            suspendAllAnchors()
          } else if (!prevSuspended && activeIpc?.reason === 'network_changed') {
            markRoutesStale('network_changed', null)
          }
          const tasks = []
          for (const entry of dhtPool.values()) {
            if (entry.destroyed) continue
            if (target) failPendingDialsForSuspend(entry)
            const fn = target ? entry.dht.suspend : entry.dht.resume
            if (typeof fn === 'function') {
              tasks.push(Promise.resolve().then(() => fn.call(entry.dht)).catch(() => {}))
            }
          }
          await Promise.all(tasks)
          if (activeIpc && pendingIpc === activeIpc) {
            pendingIpc = null
            emitLifecycleAck(activeIpc.targetSuspended, activeIpc.reqId)
          }
        }
      } finally {
        lifecycleLoop = null
      }
    })()
    return lifecycleLoop
  }

  function handleSuspend (opts) { return enqueueLifecycle(true, opts) }
  function handleResume (opts) { return enqueueLifecycle(false, opts) }

  function handleCloseGateway (gatewayId, rawReason = null) {
    const closeReason = sanitiseDiagToken(rawReason) || 'unspecified'
    recordDiagnostic(gatewayId, null, 'gateway_close', 'lifecycle', null, null, 0, { reason: closeReason })
    closeGatewayAnchor(gatewayId, closeReason)
    const affectedDhts = new Set()
    const orphanedEsts = new Set()
    for (const [sid, entry] of [...streams.entries()]) {
      if (entry.gatewayId === gatewayId) {
        const dhtEntry = entry.dhtEntry
        if (dhtEntry) dhtEntry.nonReusableTargets.delete(entry.targetKeyHex)
        const wasFocused = isEntryFocused(dhtEntry, entry)
        const est = entry.isEstablishmentLeader ? entry.establishment : null
        const released = destroyStreamEntry(sid, { sendResetFrame: false, reschedule: false })
        if (est && !est.settled) orphanedEsts.add(est)
        if (dhtEntry && !dhtEntry.destroyed && (released || wasFocused || dhtEntry.dialQueue.length === 0)) {
          affectedDhts.add(dhtEntry)
        }
      }
    }
    for (const est of orphanedEsts) {
      if (!est.settled) promoteEstablishmentFollower(est)
    }
    for (const dhtEntry of dhtPool.values()) {
      for (const [tk, gid] of [...dhtEntry.targetGateways.entries()]) {
        if (gid === gatewayId) { dhtEntry.targetGateways.delete(tk); dhtEntry.nonReusableTargets.delete(tk) }
      }
      if (dhtEntry.focusedGatewayId === gatewayId) {
        dhtEntry.focusedGatewayId = null
        if (!dhtEntry.destroyed && dhtEntry.dialQueue.length > 0) affectedDhts.add(dhtEntry)
      }
    }
    for (const dhtEntry of affectedDhts) {
      if (dhtEntry.dialQueue.length === 0) clearDhtCooldownTimer(dhtEntry)
      else if (!closed && !dhtEntry.destroyed) scheduleNextDial(dhtEntry)
    }
  }

  function computeKeepaliveStatusForGateway (gatewayId) {
    const anchor = gatewayId ? anchors.get(gatewayId) : null
    if (suspended) return { state: 'suspended', heartbeatAgeMs: null, routeGen: null }
    if (anchor) {
      const hbAgeMs = anchor.lastHeartbeatAt > 0 ? Math.max(0, Math.round(now() - anchor.lastHeartbeatAt)) : null
      const timeoutMs = getAnchorHeartbeatTimeoutMs(anchor)
      const isStale = anchor.stale || (
        anchor.opened && anchor.lastHeartbeatAt > 0 && timeoutMs > 0 &&
        now() - anchor.lastHeartbeatAt >= timeoutMs &&
        !(anchor.freezeGraceUntil > 0 && now() < anchor.freezeGraceUntil)
      )
      return { state: isStale ? 'stale' : (anchor.opened ? 'open' : 'dialing'), heartbeatAgeMs: hbAgeMs, routeGen: anchor.routeGen }
    }
    if (gatewayId && unsupportedKeepalive.has(gatewayId)) return { state: 'unsupported', heartbeatAgeMs: null, routeGen: null }
    return { state: 'idle', heartbeatAgeMs: null, routeGen: null }
  }

  function collectGatewaySummaries () {
    const byGateway = new Map()
    const ensure = (gid) => {
      if (!gid || gid.startsWith('p2p-probe-') || gid.startsWith('invite:')) return null
      const alias = gatewayIdPrefix(gid)
      if (!alias) return null
      let item = byGateway.get(gid)
      if (!item) {
        if (byGateway.size >= MAX_TARGET_GATEWAYS) return null
        const ka = computeKeepaliveStatusForGateway(gid)
        item = { gateway_prefix: alias, keepalive_state: ka.state, heartbeat_age_ms: ka.heartbeatAgeMs, route_gen: ka.routeGen, focused: false }
        byGateway.set(gid, item)
      }
      return item
    }
    for (const gid of anchors.keys()) ensure(gid)
    for (const gid of unsupportedKeepalive.keys()) ensure(gid)
    for (const dhtEntry of dhtPool.values()) {
      if (dhtEntry.destroyed) continue
      const map = getRoutesMap(dhtEntry.dht)
      for (const [tk, gid] of dhtEntry.targetGateways.entries()) {
        const item = ensure(gid)
        if (!item) continue
        const route = map ? map.get(tk) : null
        if (route && typeof route._hermesRouteGen === 'number' && item.route_gen === null) item.route_gen = route._hermesRouteGen
        if (dhtEntry.focusedGatewayId === gid) item.focused = true
      }
    }
    return [...byGateway.values()]
  }

  function handleGetDiagnostics (msg) {
    const reqId = Number(msg.req_id || 0)
    const isFull = msg.all === true || typeof msg.after_seq === 'number'
    const gatewayId = !isFull && typeof msg.gateway_id === 'string' && msg.gateway_id.length > 0 ? msg.gateway_id : null
    const prefix = gatewayId ? gatewayIdPrefix(gatewayId) : ''
    let dht = null
    if (gatewayId) {
      const a = anchors.get(gatewayId)
      if (a?.dhtEntry && !a.dhtEntry.destroyed) dht = a.dhtEntry.dht
      if (!dht) for (const e of streams.values()) { if (e.gatewayId === gatewayId && e.dhtEntry && !e.dhtEntry.destroyed) { dht = e.dhtEntry.dht; break } }
    } else if (isFull) {
      for (const d of dhtPool.values()) { if (!d.destroyed && d.dht) { dht = d.dht; break } }
    }

    const afterSeq = isFull && typeof msg.after_seq === 'number' && Number.isSafeInteger(msg.after_seq) && msg.after_seq >= 0 ? msg.after_seq : 0
    const sourceEvents = isFull
      ? diagnosticEvents.filter((e) => (e.seq || 0) > afterSeq)
      : (gatewayId ? (prefix ? diagnosticEvents.filter((e) => e.gateway_prefix === prefix) : []) : diagnosticEvents.slice())
    const ka = isFull
      ? { state: suspended ? 'suspended' : (anchors.size > 0 ? 'active' : 'idle'), heartbeatAgeMs: null, routeGen: null }
      : computeKeepaliveStatusForGateway(gatewayId)
    let nat = dht ? readLocalDhtNat(dht) : { randomized: null, firewalled: null }
    const natSrc = isFull ? diagnosticEvents : sourceEvents
    if (!dht && natSrc.length > 0) {
      const last = natSrc[natSrc.length - 1]
      nat = { randomized: typeof last.randomized === 'boolean' ? last.randomized : null, firewalled: typeof last.firewalled === 'boolean' ? last.firewalled : null }
    }

    const gateways = isFull && afterSeq === 0 ? collectGatewaySummaries() : undefined
    const events = []
    const reply = {
      op: 'diagnostics', proto: IPC_PROTOCOL_VERSION, req_id: reqId, dht: nat, keepalive_state: ka.state,
      ...(ka.heartbeatAgeMs !== null ? { heartbeat_age_ms: ka.heartbeatAgeMs } : {}),
      ...(ka.routeGen !== null ? { route_gen: ka.routeGen } : {}),
      dropped_events: droppedDiagnosticEvents,
      ...(isFull ? { total_events: diagnosticEvents.length, has_more: false, last_seq: afterSeq } : {}),
      ...(gateways ? { gateways } : {}),
      events
    }
    const maxBytes = isFull ? DIAGNOSTICS_PAGE_MAX_BYTES : MAX_FRAME_PAYLOAD
    if (gateways) while (gateways.length > 0 && b4a.byteLength(JSON.stringify(reply), 'utf8') > maxBytes) gateways.pop()
    if (isFull) {
      let used = b4a.byteLength(JSON.stringify(reply), 'utf8')
      for (const item of sourceEvents) {
        const bytes = b4a.byteLength(JSON.stringify(item), 'utf8') + 1
        if (used + bytes > maxBytes) {
          if (events.length === 0 && used + bytes <= MAX_FRAME_PAYLOAD) { events.push(item); used += bytes }
          break
        }
        events.push(item); used += bytes
      }
      reply.has_more = events.length < sourceEvents.length
      reply.last_seq = events.length > 0 ? events[events.length - 1].seq : afterSeq
    } else {
      events.push(...(sourceEvents.length > SINGLE_GATEWAY_DIAGNOSTIC_LIMIT ? sourceEvents.slice(-SINGLE_GATEWAY_DIAGNOSTIC_LIMIT) : sourceEvents))
      while (events.length > 0 && b4a.byteLength(JSON.stringify(reply), 'utf8') > MAX_FRAME_PAYLOAD) events.shift()
    }
    while (events.length > 0 && b4a.byteLength(JSON.stringify(reply), 'utf8') > MAX_FRAME_PAYLOAD) {
      events.pop()
      if (isFull) { reply.has_more = true; reply.last_seq = events.length > 0 ? events[events.length - 1].seq : afterSeq }
    }
    sendControl(reply)
  }

  function handleControl (payload) {
    let msg
    try { msg = JSON.parse(b4a.toString(payload, 'utf8')) } catch { return }
    if (!msg || typeof msg !== 'object') return
    switch (msg.op) {
      case 'open':
        handleOpen(msg)
        break
      case 'suspend': {
        const reqId = (typeof msg.req_id === 'number' && Number.isSafeInteger(msg.req_id) && msg.req_id > 0) ? msg.req_id : null
        handleSuspend({ emitAck: true, reqId })
        break
      }
      case 'resume': {
        const reqId = (typeof msg.req_id === 'number' && Number.isSafeInteger(msg.req_id) && msg.req_id > 0) ? msg.req_id : null
        const reason = typeof msg.reason === 'string' ? sanitiseDiagToken(msg.reason) : null
        handleResume({ emitAck: true, reqId, reason })
        break
      }
      case '__native_suspend':
        if (allowNativeLifecycleControl && payload.byteLength <= 128) handleSuspend({ emitAck: false }).catch(() => {})
        break
      case '__native_resume':
        if (allowNativeLifecycleControl && payload.byteLength <= 128) handleResume({ emitAck: false }).catch(() => {})
        break
      case 'invalidate_routes':
        markRoutesStale(
          typeof msg.reason === 'string' ? msg.reason : 'liveness_failed',
          typeof msg.gateway_id === 'string' && msg.gateway_id ? msg.gateway_id : null
        )
        break
      case 'close_gateway':
        if (typeof msg.gateway_id === 'string') {
          handleCloseGateway(msg.gateway_id, typeof msg.reason === 'string' ? msg.reason : null)
        }
        break
      case 'get_diagnostics':
        handleGetDiagnostics(msg)
        break
      case 'ping':
        sendControl({ op: 'pong', proto: IPC_PROTOCOL_VERSION, req_id: msg.req_id ?? 0 })
        break
      default:
        break
    }
  }

  function handleFrame (frame) {
    if (frame.type === FrameType.CONTROL) return handleControl(frame.payload)
    const entry = streams.get(frame.streamId)
    if (!entry || entry.closed) {
      if (frame.type === FrameType.DATA && frame.streamId > 0) writeIpc(encodeReset(frame.streamId, 'unknown_stream'))
      return
    }

    switch (frame.type) {
      case FrameType.DATA: {
        if (!entry.opened || entry.hostEofReceived) return
        if (entry.udxClosed || entry.udxWriteFinished || entry.udx.destroyed || entry.udx.destroying) {
          if (entry.outboundQueue.length > 0 || (entry.udxEnded && !entry.eofSentToHost)) {
            entry.lateHostDataDropped = true
            return
          }
          destroyStreamEntry(frame.streamId, { sendResetFrame: true, reason: 'stream closed before write could be sent' })
          return
        }
        const payloadLen = frame.payload.byteLength
        const potentialTxDelta = (entry.unackedFromHost + payloadLen) - entry.txBufferedBytes
        if (globalBufferedBytes + Math.max(payloadLen, potentialTxDelta) > GLOBAL_WORKLET_BUFFER_CAP) {
          destroyStreamEntry(frame.streamId, { sendResetFrame: true, reason: 'worklet global buffer cap (8 MiB) exceeded' })
          return
        }
        let ok = true
        try {
          ok = entry.udx.write(frame.payload)
        } catch (err) {
          destroyStreamEntry(frame.streamId, { sendResetFrame: true, reason: sanitiseErrorMessage(err) })
          return
        }
        entry.unackedFromHost += payloadLen
        if (!ok || entry.udxWritePaused) {
          entry.udxWritePaused = true
          const added = Math.max(0, entry.unackedFromHost - entry.txBufferedBytes)
          if (added > 0) {
            entry.txBufferedBytes += added
            globalBufferedBytes += added
          }
        } else {
          maybeGrantHostWindow(entry)
        }
        break
      }
      case FrameType.EOF:
        entry.hostEofReceived = true
        try { entry.udx.end() } catch {}
        maybeCleanupCleanStream(entry)
        break
      case FrameType.RESET:
        destroyStreamEntry(frame.streamId, { sendResetFrame: false })
        break
      case FrameType.WINDOW_UPDATE:
        entry.sendCredit += readU32BE(frame.payload, 0)
        flushEntryOutbound(entry)
        break
      default:
        break
    }
  }

  ipc.on('data', (chunk) => {
    if (closed) return
    let frames
    try {
      frames = decoder.push(chunk)
    } catch (err) {
      sendControl({ op: 'fatal', proto: IPC_PROTOCOL_VERSION, message: sanitiseErrorMessage(err) })
      const shuttingDown = shutdown().finally(() => {
        try { ipc.end?.() } catch {}
        try { ipc.destroy?.() } catch {}
      })
      if (typeof onFatal === 'function') {
        try { onFatal(err, shuttingDown) } catch {}
      }
      return
    }
    for (const frame of frames) {
      if (closed) break
      handleFrame(frame)
    }
  })

  ipc.on('drain', () => {
    ipcBackpressured = false
    for (const entry of streams.values()) {
      flushEntryOutbound(entry)
      if (ipcBackpressured) break
    }
  })

  function shutdown () {
    if (shutdownPromise) return shutdownPromise
    closed = true
    for (const gid of [...pendingAnchors.keys()]) cancelPendingAnchor(gid)
    for (const anchor of [...anchors.values()]) closeAnchor(anchor)
    anchors.clear()
    unsupportedKeepalive.clear()
    for (const sid of [...streams.keys()]) {
      destroyStreamEntry(sid, { sendResetFrame: false, reschedule: false })
    }
    const destroyTasks = []
    for (const entry of dhtPool.values()) {
      entry.destroyed = true
      clearDhtCooldownTimer(entry)
      clearDhtBootstrapTimer(entry)
      entry.bootstrapWaiters.length = 0
      entry.dialQueue.length = 0
      entry.randomPunchInFlight = null
      for (const est of entry.establishments.values()) {
        est.settled = true
        est.followers.length = 0
        est.leader = null
      }
      entry.establishments.clear()
      entry.targetGateways.clear()
      entry.targetHashToKey.clear()
      entry.nonReusableTargets.clear()
      destroyTasks.push(Promise.resolve().then(() => entry.dht.destroy()).catch(() => {}))
    }
    dhtPool.clear()
    shutdownPromise = Promise.all(destroyTasks).then(() => {})
    return shutdownPromise
  }

  ipc.once('end', () => { shutdown() })
  ipc.once('close', () => { shutdown() })
  ipc.on('error', () => { shutdown() })

  recordDiagnostic('', null, 'worklet_start', 'lifecycle', null, null, 0)
  sendControl({ op: 'ready', proto: IPC_PROTOCOL_VERSION, version: 1 })

  return {
    suspend: handleSuspend,
    resume: handleResume,
    shutdown,
    stats () {
      let queuedDialCount = 0
      let activeRandomPunchCount = 0
      let singleFlightFollowerCount = 0
      let nonReusableTargetCount = 0
      for (const entry of dhtPool.values()) {
        queuedDialCount += entry.dialQueue.length
        nonReusableTargetCount += entry.nonReusableTargets.size
        for (const est of entry.establishments.values()) {
          if (!est.settled) singleFlightFollowerCount += est.followers.length
        }
        if (entry.randomPunchInFlight) activeRandomPunchCount += 1
      }
      return {
        dhtCount: dhtPool.size,
        streamCount: streams.size,
        anchorCount: anchors.size,
        unsupportedKeepaliveCount: unsupportedKeepalive.size,
        nonReusableTargetCount,
        globalBufferedBytes,
        suspended,
        desiredSuspended,
        queuedDialCount: queuedDialCount + singleFlightFollowerCount,
        singleFlightFollowerCount,
        activeRandomPunchCount
      }
    }
  }
}

module.exports = {
  createWorkletHost,
  resolveDefaultMonoNow
}
