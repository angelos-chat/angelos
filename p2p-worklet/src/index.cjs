// Bare Kit worklet entry point for Angelos (iOS + Android).
// Registers process-safe uncaught-error handlers before starting HyperDHT so JS exceptions
// report sanitised fatal frames over Bare.IPC instead of aborting the host silently (N9).
//
// CommonJS on purpose: Bare Kit (V8 on iOS, QuickJS on Android) loads this worklet bundle via
// bare-pack as a CommonJS entry point (and avoids ESM incompatibilities across Bare engines).

'use strict'

const {
  IPC_PROTOCOL_VERSION,
  encodeControl,
  isNonFatalDhtRejection,
  sanitiseErrorMessage
} = require('./protocol.cjs')

const runtime = typeof Bare !== 'undefined' ? Bare : null
const ipc = runtime ? runtime.IPC : null

if (!ipc) {
  throw new Error('hermes-p2p-worklet entry requires Bare.IPC')
}

let exiting = false
function exitOnFatal () {
  if (exiting) return
  exiting = true
  try { ipc.end?.() } catch {}
  if (runtime && typeof runtime.exit === 'function') {
    runtime.exit(1)
  }
}

function handleFatal (err) {
  if (exiting) return
  try {
    ipc.write(
      encodeControl({
        op: 'fatal',
        proto: IPC_PROTOCOL_VERSION,
        message: sanitiseErrorMessage(err)
      })
    )
  } catch {}
  exitOnFatal()
}

function handleUnhandledRejection (err) {
  if (isNonFatalDhtRejection(err)) {
    try {
      console.error(`[p2p-worklet] non-fatal unhandled DHT rejection (${err.code}): ${sanitiseErrorMessage(err)}`)
    } catch {}
    return
  }
  handleFatal(err)
}

if (runtime && typeof runtime.on === 'function') {
  runtime.on('uncaughtException', handleFatal)
  runtime.on('unhandledRejection', handleUnhandledRejection)
}

// Loaded after the handlers above, so a failure here (say, a missing native addon) ends only the
// worklet (exit code 1) and does not abort the app. The `fatal` frame may not arrive before the exit.
const DHT = require('hyperdht')
const { createWorkletHost } = require('./worklet-core.cjs')

const host = createWorkletHost({
  ipc,
  DHT,
  onFatal: (_err, done) => {
    const stop = setTimeout(() => exitOnFatal(), 2000)
    if (stop.unref) stop.unref()
    Promise.resolve(done).finally(() => {
      clearTimeout(stop)
      exitOnFatal()
    })
  }
})

if (runtime && typeof runtime.on === 'function') {
  runtime.on('suspend', () => {
    host.suspend({ emitAck: false }).catch(() => {})
  })
  runtime.on('resume', () => {
    host.resume({ emitAck: false }).catch(() => {})
  })
  runtime.on('teardown', () => {
    host.shutdown().catch(() => {})
  })
}
