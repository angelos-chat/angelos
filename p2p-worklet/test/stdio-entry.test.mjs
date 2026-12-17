// Unit & child-process tests for `src/index-stdio.cjs` and stdio-specific behaviors in
// `src/worklet-core.cjs` (reserved `__native_suspend`/`__native_resume` control ops, clean EOF
// shutdown, fatal frame + exit code 1 on malformed header, stdout console redirection, and
// memoized concurrent shutdown).

import test from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { Duplex } from 'node:stream'
import b4a from 'b4a'

import {
  FrameDecoder,
  FrameType,
  IPC_PROTOCOL_VERSION,
  encodeControl
} from '../src/protocol.cjs'
import { createWorkletHost } from '../src/worklet-core.cjs'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const STDIO_ENTRY = path.resolve(__dirname, '../src/index-stdio.cjs')
const VALID_HEX = 'a'.repeat(64)

const RUNTIME_BIN = (process.env.P2P_STDIO_RUNTIME || '').trim() || process.execPath

function spawnStdio (args = [STDIO_ENTRY], bin = RUNTIME_BIN) {
  const proc = spawn(bin, args, {
    stdio: ['pipe', 'pipe', 'pipe'],
    env: { PATH: process.env.PATH || '/usr/local/bin:/usr/bin:/bin' }
  })
  const decoder = new FrameDecoder()
  const frames = []
  const waiters = []
  let stderr = ''

  proc.stderr.on('data', (chunk) => {
    stderr += chunk.toString('utf8')
  })

  proc.stdout.on('data', (chunk) => {
    for (const frame of decoder.push(chunk)) {
      const msg = frame.type === FrameType.CONTROL
        ? JSON.parse(b4a.toString(frame.payload, 'utf8'))
        : null
      const item = { frame, msg }
      const idx = waiters.findIndex((w) => w.pred(item))
      if (idx >= 0) {
        const [w] = waiters.splice(idx, 1)
        w.resolve(item)
      } else {
        frames.push(item)
      }
    }
  })

  function nextControl (pred, timeoutMs = 5000) {
    const existing = frames.findIndex((item) => item.msg && pred(item.msg))
    if (existing >= 0) {
      return Promise.resolve(frames.splice(existing, 1)[0].msg)
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        const i = waiters.findIndex((w) => w.resolve === onMatch)
        if (i >= 0) waiters.splice(i, 1)
        reject(new Error(`timed out waiting for control frame; stderr=${stderr}`))
      }, timeoutMs)
      const onMatch = (item) => {
        clearTimeout(timer)
        resolve(item.msg)
      }
      waiters.push({ pred: (item) => Boolean(item.msg && pred(item.msg)), resolve: onMatch })
    })
  }

  function waitExit (timeoutMs = 5000) {
    if (proc.exitCode !== null) return Promise.resolve(proc.exitCode)
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        try { proc.kill('SIGKILL') } catch {}
        reject(new Error(`stdio worklet timed out waiting to exit; stderr=${stderr}`))
      }, timeoutMs)
      proc.once('exit', (code) => {
        clearTimeout(timer)
        resolve(code)
      })
    })
  }

  return {
    proc,
    frames,
    nextControl,
    waitExit,
    getStderr: () => stderr
  }
}

test('index-stdio: ready, __native_suspend/__native_resume without acks, regular suspend/resume, and clean EOF exit', async (t) => {
  const child = spawnStdio()
  t.after(() => { try { child.proc.kill('SIGKILL') } catch {} })

  const ready = await child.nextControl((m) => m.op === 'ready')
  assert.equal(ready.proto, IPC_PROTOCOL_VERSION)

  child.proc.stdin.write(encodeControl({ op: 'ping', proto: IPC_PROTOCOL_VERSION, req_id: 1 }))
  const pong1 = await child.nextControl((m) => m.op === 'pong' && m.req_id === 1)
  assert.equal(pong1.req_id, 1)

  // `__native_suspend` suspends the host WITHOUT emitting a `suspended` ack frame.
  child.proc.stdin.write(encodeControl({ op: '__native_suspend', proto: IPC_PROTOCOL_VERSION }))
  child.proc.stdin.write(encodeControl({
    op: 'open',
    proto: IPC_PROTOCOL_VERSION,
    req_id: 2,
    stream_id: 1,
    gateway_id: 'gw1',
    target_key: VALID_HEX,
    device_seed: VALID_HEX,
    bootstrap: ['127.0.0.1:49737']
  }))
  const openErr = await child.nextControl((m) => m.op === 'open_error' && m.req_id === 2)
  assert.equal(openErr.code, 'SUSPENDED')

  // `__native_resume` lifts suspension WITHOUT emitting a `resumed` ack frame.
  // Verify with a loopback-only stream open that the host is no longer rejecting as SUSPENDED
  // (a ping succeeds even while suspended, so it would not catch a broken resume handler).
  child.proc.stdin.write(encodeControl({ op: '__native_resume', proto: IPC_PROTOCOL_VERSION }))
  child.proc.stdin.write(encodeControl({
    op: 'open',
    proto: IPC_PROTOCOL_VERSION,
    req_id: 3,
    stream_id: 2,
    gateway_id: 'gw1',
    target_key: VALID_HEX,
    device_seed: VALID_HEX,
    bootstrap: ['127.0.0.1:1'],
    timeout_ms: 500
  }))
  const openAfterResume = await child.nextControl((m) => m.op === 'open_error' && m.req_id === 3)
  assert.notEqual(
    openAfterResume.code,
    'SUSPENDED',
    'stream open after __native_resume must no longer fail with SUSPENDED'
  )
  assert.equal(
    child.frames.some((f) => f.msg && (f.msg.op === 'suspended' || f.msg.op === 'resumed')),
    false,
    '__native_suspend / __native_resume must never emit lifecycle ack frames'
  )

  // Normal IPC `suspend` / `resume` still emit correlated ack frames.
  child.proc.stdin.write(encodeControl({ op: 'suspend', proto: IPC_PROTOCOL_VERSION, req_id: 10 }))
  const sus = await child.nextControl((m) => m.op === 'suspended' && m.req_id === 10)
  assert.equal(sus.req_id, 10)
  child.proc.stdin.write(encodeControl({ op: 'resume', proto: IPC_PROTOCOL_VERSION, req_id: 11 }))
  const res = await child.nextControl((m) => m.op === 'resumed' && m.req_id === 11)
  assert.equal(res.req_id, 11)

  // Closing stdin shuts down cleanly with exit code 0.
  child.proc.stdin.end()
  const code = await child.waitExit()
  assert.equal(code, 0)
})

test('index-stdio: malformed frame header emits fatal control frame and exits with code 1', async (t) => {
  const child = spawnStdio()
  t.after(() => { try { child.proc.kill('SIGKILL') } catch {} })

  await child.nextControl((m) => m.op === 'ready')

  // Invalid frame type 0xFF with stream_id=0 and len=0.
  const badHeader = Buffer.alloc(9)
  badHeader[0] = 0xff
  child.proc.stdin.write(badHeader)

  const fatal = await child.nextControl((m) => m.op === 'fatal')
  assert.equal(fatal.proto, IPC_PROTOCOL_VERSION)
  assert.ok(typeof fatal.message === 'string' && fatal.message.length > 0)

  const code = await child.waitExit()
  assert.equal(code, 1)
})

test('index-stdio: fatal framing error still exits 1 when stdin closes while dht.destroy() is pending', async (t) => {
  const script = `
    const DHT = require('hyperdht');
    const origDestroy = DHT.prototype.destroy;
    DHT.prototype.destroy = function (...args) {
      return new Promise((resolve) => setTimeout(resolve, 80)).then(() => origDestroy.apply(this, args));
    };
    require(${JSON.stringify(STDIO_ENTRY)});
  `
  const child = spawnStdio(['-e', script], process.execPath)
  t.after(() => { try { child.proc.kill('SIGKILL') } catch {} })

  await child.nextControl((m) => m.op === 'ready')

  // Create an active loopback-only DHT entry so shutdown has a slow dht.destroy() in flight.
  child.proc.stdin.write(encodeControl({
    op: 'open',
    proto: IPC_PROTOCOL_VERSION,
    req_id: 1,
    stream_id: 1,
    gateway_id: 'gw-slow',
    target_key: VALID_HEX,
    device_seed: VALID_HEX,
    bootstrap: ['127.0.0.1:1'],
    timeout_ms: 500
  }))
  await child.nextControl((m) => m.op === 'open_error' && m.req_id === 1)

  const badHeader = Buffer.alloc(9)
  badHeader[0] = 0xff
  child.proc.stdin.write(badHeader)

  const fatal = await child.nextControl((m) => m.op === 'fatal')
  assert.equal(fatal.proto, IPC_PROTOCOL_VERSION)
  // Close stdin immediately upon seeing fatal while the 80 ms dht.destroy() is still pending.
  child.proc.stdin.end()

  const code = await child.waitExit()
  assert.equal(code, 1, 'stdin EOF during fatal teardown must not downgrade exit code 1 to 0')
})

test('index-stdio: uncaught exception after stdin EOF escalates exit code from 0 to 1', async (t) => {
  const script = `
    const DHT = require('hyperdht');
    const origDestroy = DHT.prototype.destroy;
    DHT.prototype.destroy = function (...args) {
      setTimeout(() => { throw new Error('uncaught-during-shutdown'); }, 20);
      return new Promise((resolve) => setTimeout(resolve, 100)).then(() => origDestroy.apply(this, args));
    };
    require(${JSON.stringify(STDIO_ENTRY)});
  `
  const child = spawnStdio(['-e', script], process.execPath)
  t.after(() => { try { child.proc.kill('SIGKILL') } catch {} })

  await child.nextControl((m) => m.op === 'ready')

  // Create an active loopback-only DHT entry so stdin EOF enters shutdown and awaits dht.destroy().
  child.proc.stdin.write(encodeControl({
    op: 'open',
    proto: IPC_PROTOCOL_VERSION,
    req_id: 2,
    stream_id: 1,
    gateway_id: 'gw-eof-escalate',
    target_key: VALID_HEX,
    device_seed: VALID_HEX,
    bootstrap: ['127.0.0.1:1'],
    timeout_ms: 500
  }))
  await child.nextControl((m) => m.op === 'open_error' && m.req_id === 2)

  // End stdin FIRST so exit(0) latches exiting = true with exitCode = 0; the uncaught exception
  // fired during dht.destroy() must escalate exitCode from 0 to 1.
  child.proc.stdin.end()

  const code = await child.waitExit()
  assert.equal(code, 1, 'uncaught exception during normal shutdown must escalate exit code from 0 to 1')
})

test('index-stdio: Bare-style console fallback redirects to stderr without noisy assert/time output', async (t) => {
  const script = `
    console.Console = undefined;
    require(${JSON.stringify(STDIO_ENTRY)});
    console.log('fallback-log');
    console.assert(true, 'should-not-appear');
    console.assert(false, 'expected-assert-msg');
    console.time('fallback-timer');
    console.timeEnd('fallback-timer');
    console.count('fallback-cnt');
    console.groupEnd();
  `
  const child = spawnStdio(['-e', script], process.execPath)
  t.after(() => { try { child.proc.kill('SIGKILL') } catch {} })

  const ready = await child.nextControl((m) => m.op === 'ready')
  assert.equal(ready.proto, IPC_PROTOCOL_VERSION)

  child.proc.stdin.write(encodeControl({ op: 'ping', proto: IPC_PROTOCOL_VERSION, req_id: 8 }))
  await child.nextControl((m) => m.op === 'pong' && m.req_id === 8)

  child.proc.stdin.end()
  const code = await child.waitExit()
  assert.equal(code, 0)
  const err = child.getStderr()
  assert.ok(err.includes('fallback-log'))
  assert.ok(!err.includes('should-not-appear'), 'passing console.assert(true) must stay silent')
  assert.ok(err.includes('expected-assert-msg'))
  assert.ok(err.includes('fallback-timer:'))
  assert.ok(err.includes('fallback-cnt: 1'))
})

test('index-stdio: console.log/dir/table write to stderr without corrupting stdout IPC framing', async (t) => {
  const script = `
    require(${JSON.stringify(STDIO_ENTRY)});
    console.log('stdout-guard-log');
    console.dir({ guard: true });
    console.table([{ k: 'v' }]);
  `
  const child = spawnStdio(['-e', script], process.execPath)
  t.after(() => { try { child.proc.kill('SIGKILL') } catch {} })

  const ready = await child.nextControl((m) => m.op === 'ready')
  assert.equal(ready.proto, IPC_PROTOCOL_VERSION)

  child.proc.stdin.write(encodeControl({ op: 'ping', proto: IPC_PROTOCOL_VERSION, req_id: 7 }))
  await child.nextControl((m) => m.op === 'pong' && m.req_id === 7)

  child.proc.stdin.end()
  const code = await child.waitExit()
  assert.equal(code, 0)
  assert.ok(child.getStderr().includes('stdout-guard-log'), 'console output should land on stderr')
})

test('worklet-core: __native_suspend is ignored unless allowNativeLifecycleControl is enabled', async () => {
  const [hostIpc, workletIpc] = (() => {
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
  })()

  class FakeDHT {
    ready () { return Promise.resolve() }
    destroy () { return Promise.resolve() }
    static keyPair () { return { publicKey: b4a.alloc(32), secretKey: b4a.alloc(64) } }
  }

  const host = createWorkletHost({ ipc: workletIpc, DHT: FakeDHT })
  hostIpc.write(encodeControl({ op: '__native_suspend', proto: IPC_PROTOCOL_VERSION }))
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(host.stats().suspended, false)
  assert.equal(host.stats().desiredSuspended, false)
  await host.shutdown()
})

test('worklet-core: concurrent shutdown() calls await the same in-flight dht.destroy() promise', async () => {
  const [hostIpc, workletIpc] = (() => {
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
  })()

  let resolveDestroy
  let destroyCalls = 0
  class SlowDestroyDHT {
    ready () { return Promise.resolve() }
    connect () {
      const s = new Duplex({ read () {}, write (_c, _e, cb) { cb() } })
      return s
    }
    destroy () {
      destroyCalls++
      return new Promise((resolve) => { resolveDestroy = resolve })
    }
    static keyPair () { return { publicKey: b4a.alloc(32), secretKey: b4a.alloc(64) } }
  }

  const host = createWorkletHost({ ipc: workletIpc, DHT: SlowDestroyDHT })
  // Open one stream so a DHT entry exists in dhtPool.
  hostIpc.write(encodeControl({
    op: 'open',
    proto: IPC_PROTOCOL_VERSION,
    req_id: 1,
    stream_id: 1,
    gateway_id: 'gw1',
    target_key: VALID_HEX,
    device_seed: VALID_HEX,
    bootstrap: ['127.0.0.1:49737']
  }))
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(host.stats().dhtCount, 1)

  let firstDone = false
  let secondDone = false
  const p1 = host.shutdown().then(() => { firstDone = true })
  const p2 = host.shutdown().then(() => { secondDone = true })
  await new Promise((r) => setTimeout(r, 20))
  assert.equal(destroyCalls, 1)
  assert.equal(firstDone, false)
  assert.equal(secondDone, false, 'second shutdown() must await the in-flight dht.destroy()')

  resolveDestroy()
  await Promise.all([p1, p2])
  assert.equal(firstDone, true)
  assert.equal(secondDone, true)
})

test('worklet-core: framing error invokes onFatal immediately without waiting for slow dht.destroy()', async () => {
  const [hostIpc, workletIpc] = (() => {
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
  })()

  let resolveDestroy
  class SlowDestroyDHT {
    ready () { return Promise.resolve() }
    connect () {
      return new Duplex({ read () {}, write (_c, _e, cb) { cb() } })
    }
    destroy () {
      return new Promise((resolve) => { resolveDestroy = resolve })
    }
    static keyPair () { return { publicKey: b4a.alloc(32), secretKey: b4a.alloc(64) } }
  }

  let fatalCalled = false
  let fatalDonePromise = null
  let shutdownSettled = false
  createWorkletHost({
    ipc: workletIpc,
    DHT: SlowDestroyDHT,
    onFatal: (_err, done) => {
      fatalCalled = true
      fatalDonePromise = Promise.resolve(done).then(() => { shutdownSettled = true })
    }
  })

  hostIpc.write(encodeControl({
    op: 'open',
    proto: IPC_PROTOCOL_VERSION,
    req_id: 1,
    stream_id: 1,
    gateway_id: 'gw1',
    target_key: VALID_HEX,
    device_seed: VALID_HEX,
    bootstrap: ['127.0.0.1:49737']
  }))
  await new Promise((r) => setTimeout(r, 20))

  const badHeader = Buffer.alloc(9)
  badHeader[0] = 0xff
  hostIpc.write(badHeader)
  await new Promise((r) => setTimeout(r, 20))

  assert.equal(fatalCalled, true, 'onFatal must be invoked immediately while dht.destroy() is still pending')
  assert.equal(shutdownSettled, false, 'dht.destroy() should still be pending')

  resolveDestroy()
  await fatalDonePromise
  assert.equal(shutdownSettled, true)
})

test('index-stdio: non-fatal DHTError REQUEST_DESTROYED and IO_SUSPENDED rejections log and keep process alive', async (t) => {
  const script = `
    require(${JSON.stringify(STDIO_ENTRY)});
    setTimeout(() => {
      Promise.reject(Object.assign(new Error('Request destroyed'), { name: 'DHTError', code: 'REQUEST_DESTROYED' }));
      Promise.reject(Object.assign(new Error('IO is suspended'), { name: 'DHTError', code: 'IO_SUSPENDED' }));
    }, 20);
  `
  const child = spawnStdio(['-e', script], process.execPath)
  t.after(() => { try { child.proc.kill('SIGKILL') } catch {} })

  await child.nextControl((m) => m.op === 'ready')
  await new Promise((r) => setTimeout(r, 80))

  // Worklet must still be alive, emit no fatal frame, and answer ping cleanly.
  assert.equal(child.proc.exitCode, null, 'non-fatal DHTError rejections must not exit the worklet')
  assert.equal(child.frames.some((f) => f.msg && f.msg.op === 'fatal'), false, 'must not emit fatal frame')

  child.proc.stdin.write(encodeControl({ op: 'ping', proto: IPC_PROTOCOL_VERSION, req_id: 42 }))
  const pong = await child.nextControl((m) => m.op === 'pong' && m.req_id === 42)
  assert.equal(pong.req_id, 42)
  assert.match(child.getStderr(), /REQUEST_DESTROYED/)
  assert.match(child.getStderr(), /IO_SUSPENDED/)

  child.proc.stdin.end()
  assert.equal(await child.waitExit(), 0)
})

test('index-stdio: unrelated rejections and DHTError REQUEST_TIMEOUT remain strictly fatal', async (t) => {
  for (const expr of [
    `new Error('unexpected-rejection')`,
    `Object.assign(new Error('Request timed out'), { name: 'DHTError', code: 'REQUEST_TIMEOUT' })`
  ]) {
    const script = `
      require(${JSON.stringify(STDIO_ENTRY)});
      setTimeout(() => { Promise.reject(${expr}); }, 20);
    `
    const child = spawnStdio(['-e', script], process.execPath)
    t.after(() => { try { child.proc.kill('SIGKILL') } catch {} })

    await child.nextControl((m) => m.op === 'ready')
    const fatal = await child.nextControl((m) => m.op === 'fatal')
    assert.equal(fatal.proto, IPC_PROTOCOL_VERSION)
    assert.equal(await child.waitExit(), 1, `expected exit code 1 for ${expr}`)
  }
})

test('index.cjs (Bare entry): ignores DHTError REQUEST_DESTROYED / IO_SUSPENDED and keeps other rejections fatal', async (t) => {
  const bareEntry = path.resolve(__dirname, '../src/index.cjs')
  const script = `
    const { EventEmitter } = require('node:events');
    const ipc = new EventEmitter();
    const writes = [];
    ipc.write = (buf) => { writes.push(buf); return true; };
    ipc.end = () => {};
    ipc.destroy = () => {};
    const listeners = new Map();
    const exits = [];
    global.Bare = {
      IPC: ipc,
      on (ev, fn) {
        if (!listeners.has(ev)) listeners.set(ev, []);
        listeners.get(ev).push(fn);
      },
      exit (code) { exits.push(code); }
    };
    require(${JSON.stringify(bareEntry)});
    const emit = (ev, arg) => (listeners.get(ev) || []).forEach((fn) => fn(arg));
    emit('unhandledRejection', Object.assign(new Error('Request destroyed'), { name: 'DHTError', code: 'REQUEST_DESTROYED' }));
    emit('unhandledRejection', Object.assign(new Error('IO is suspended'), { name: 'DHTError', code: 'IO_SUSPENDED' }));
    if (exits.length !== 0) process.exit(2);
    emit('unhandledRejection', Object.assign(new Error('Request timed out'), { name: 'DHTError', code: 'REQUEST_TIMEOUT' }));
    if (exits.length !== 1 || exits[0] !== 1) process.exit(3);
    process.stdout.write('OK:' + writes.length);
    process.exit(0);
  `
  const proc = spawn(process.execPath, ['-e', script], {
    stdio: ['ignore', 'pipe', 'pipe'],
    env: { PATH: process.env.PATH || '/usr/local/bin:/usr/bin:/bin' }
  })
  t.after(() => { try { proc.kill('SIGKILL') } catch {} })
  let out = ''
  let err = ''
  proc.stdout.on('data', (d) => { out += d.toString('utf8') })
  proc.stderr.on('data', (d) => { err += d.toString('utf8') })
  const code = await new Promise((resolve) => proc.once('exit', resolve))
  assert.equal(code, 0, `Bare entry check failed: out=${out} err=${err}`)
  assert.match(err, /REQUEST_DESTROYED/)
  assert.match(err, /IO_SUSPENDED/)
  assert.match(out, /^OK:/)
})
