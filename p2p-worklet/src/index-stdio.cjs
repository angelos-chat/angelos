// Stdio entry for the desktop app (N3): the app runs this worklet as a child process, with the
// Holepunch `bare` runtime bundled in the app (or `node`, for tests and development), and speaks
// the same framed IPC as `Bare.IPC` over the child's stdin and stdout. The streams are mapped to
// the object `worklet-core.cjs` expects: `write` returns false under backpressure and `drain`
// follows; `data`, `end`, `close` and `error` events.
//
// A process has no Bare Kit suspend and resume hooks, so the host sends them as two reserved
// control frames, `__native_suspend` and `__native_resume` (max 128 B, no ack), enabled via
// `allowNativeLifecycleControl: true` so raw chunks stream straight into `worklet-core.cjs`
// without re-decoding or copying outbound DATA frames. When stdin closes (the app quit or died),
// the worklet shuts down and the process exits.
//
// Stdout carries the binary IPC frames, so every stdout-writing console method is redirected to
// stderr before any dependency loads.
//
// CommonJS for the same reason as index.cjs.

'use strict'

const {
  IPC_PROTOCOL_VERSION,
  encodeControl,
  isNonFatalDhtRejection,
  sanitiseErrorMessage
} = require('./protocol.cjs')

const runtime = typeof Bare !== 'undefined' ? Bare : null

// Keep stdout strictly reserved for framed binary IPC.
if (!runtime && typeof console.Console === 'function') {
  const stderrConsole = new console.Console(process.stderr, process.stderr)
  for (const name of [
    'log', 'info', 'debug', 'warn', 'error', 'dir', 'dirxml', 'table',
    'count', 'countReset', 'group', 'groupCollapsed', 'groupEnd',
    'time', 'timeLog', 'timeEnd', 'assert', 'trace'
  ]) {
    if (typeof stderrConsole[name] === 'function') {
      try { console[name] = stderrConsole[name].bind(stderrConsole) } catch {}
    }
  }
} else if (typeof console.error === 'function') {
  const errLog = console.error.bind(console)
  const counts = new Map()
  const timers = new Map()
  for (const name of ['log', 'info', 'debug', 'dir', 'dirxml', 'table', 'trace']) {
    try { console[name] = errLog } catch {}
  }
  try {
    console.assert = (cond, ...args) => {
      if (!cond) errLog('Assertion failed:', ...args)
    }
  } catch {}
  try {
    console.count = (label = 'default') => {
      const key = String(label)
      const next = (counts.get(key) || 0) + 1
      counts.set(key, next)
      errLog(`${key}: ${next}`)
    }
  } catch {}
  try {
    console.countReset = (label = 'default') => {
      counts.delete(String(label))
    }
  } catch {}
  try {
    console.time = (label = 'default') => {
      timers.set(String(label), Date.now())
    }
  } catch {}
  try {
    console.timeLog = (label = 'default', ...args) => {
      const key = String(label)
      const start = timers.get(key)
      if (start !== undefined) errLog(`${key}: ${Date.now() - start}ms`, ...args)
    }
  } catch {}
  try {
    console.timeEnd = (label = 'default') => {
      const key = String(label)
      const start = timers.get(key)
      if (start !== undefined) {
        timers.delete(key)
        errLog(`${key}: ${Date.now() - start}ms`)
      }
    }
  } catch {}
  try {
    console.group = (...args) => { if (args.length) errLog(...args) }
  } catch {}
  try {
    console.groupCollapsed = (...args) => { if (args.length) errLog(...args) }
  } catch {}
  try {
    console.groupEnd = () => {}
  } catch {}
}

function openStdio () {
  if (runtime) {
    const Pipe = require('bare-pipe')
    return { input: new Pipe(0), output: new Pipe(1) }
  }
  return { input: process.stdin, output: process.stdout }
}

const { input, output } = openStdio()

class StdioIpc {
  constructor () {
    this._listeners = new Map()
  }

  on (name, fn) {
    return this._add(name, fn, false)
  }

  once (name, fn) {
    return this._add(name, fn, true)
  }

  _add (name, fn, once) {
    if (!this._listeners.has(name)) this._listeners.set(name, [])
    this._listeners.get(name).push({ fn, once })
    return this
  }

  emit (name, ...args) {
    const list = this._listeners.get(name)
    if (!list) return
    for (const listener of [...list]) {
      if (listener.once) list.splice(list.indexOf(listener), 1)
      listener.fn(...args)
    }
  }

  write (data) {
    try {
      return output.write(data)
    } catch {
      return false
    }
  }

  end () {
    try { output.end() } catch {}
  }

  destroy () {
    try { input.destroy() } catch {}
  }
}

const ipc = new StdioIpc()
let host = null
let exiting = false
let exitCode = 0

function setExitCode (code) {
  if (runtime) runtime.exitCode = code
  else process.exitCode = code
}

function hardExit (code) {
  if (runtime) runtime.exit(code)
  else process.exit(code)
}

// Shut the worklet down and leave. The process ends by itself once its writes are out; the timer
// (which alone keeps nothing alive) ends it if something lingers.
function exit (code) {
  if (code !== 0 && exitCode === 0) {
    exitCode = code
    setExitCode(code)
  }
  if (exiting) return
  exiting = true
  setExitCode(exitCode)
  const stop = setTimeout(() => hardExit(exitCode), 2000)
  if (stop.unref) stop.unref()
  Promise.resolve()
    .then(() => (host ? host.shutdown() : null))
    .catch(() => {})
    .then(() => {
      try { input.destroy() } catch {}
      // Node never closes its stdout; a bare-pipe is closed once its writes are out.
      if (runtime) {
        try { output.end() } catch {}
      }
    })
}

function fatal (err) {
  if (exiting) {
    exit(1)
    return
  }
  try {
    output.write(
      encodeControl({
        op: 'fatal',
        proto: IPC_PROTOCOL_VERSION,
        message: sanitiseErrorMessage(err)
      })
    )
  } catch {}
  exit(1)
}

function handleUnhandledRejection (err) {
  if (isNonFatalDhtRejection(err)) {
    try {
      console.error(`[p2p-worklet] non-fatal unhandled DHT rejection (${err.code}): ${sanitiseErrorMessage(err)}`)
    } catch {}
    return
  }
  fatal(err)
}

if (runtime) {
  runtime.on('uncaughtException', fatal)
  runtime.on('unhandledRejection', handleUnhandledRejection)
  runtime.on('teardown', () => {
    if (host) host.shutdown().catch(() => {})
  })
} else {
  process.on('uncaughtException', fatal)
  process.on('unhandledRejection', handleUnhandledRejection)
}

output.on('drain', () => ipc.emit('drain'))
// The app is gone: nothing left to talk to.
output.on('error', () => exit(0))

// Loaded after the handlers above, so a failure here (say, a missing native addon) reports a
// `fatal` frame and ends only this process.
const DHT = require('hyperdht')
const { createWorkletHost } = require('./worklet-core.cjs')

host = createWorkletHost({
  ipc,
  DHT,
  onFatal: () => exit(1),
  allowNativeLifecycleControl: true
})

input.on('data', (chunk) => {
  if (exiting) return
  ipc.emit('data', chunk)
})

input.on('end', () => {
  ipc.emit('end')
  exit(0)
})

input.on('close', () => {
  ipc.emit('close')
  exit(0)
})

input.on('error', (err) => {
  ipc.emit('error', err)
  exit(0)
})
