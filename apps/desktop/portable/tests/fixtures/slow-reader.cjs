// Stands in for a worklet that announces `ready` and then reads nothing until the test releases
// it, so the OS pipe and the transport's queue stay full for as long as the test needs, however
// slow the machine: the test creates `angelos-slow-reader-<pid>.release` in the temporary folder
// (TMPDIR, else /tmp: what Rust's `std::env::temp_dir` picks too). Then it drains its stdin and
// stays. After a minute without a release it drains anyway, so it can never hang a run.
'use strict'

const fs = require('fs')
const path = require('path')

const payload = Buffer.from(JSON.stringify({ op: 'ready', proto: 1 }), 'utf8')
const header = Buffer.alloc(9)
header.writeUInt8(1, 0)
header.writeUInt32BE(0, 1)
header.writeUInt32BE(payload.length, 5)
process.stdout.write(Buffer.concat([header, payload]))

const release = path.join(process.env.TMPDIR || '/tmp', `angelos-slow-reader-${process.pid}.release`)
const started = Date.now()
const poll = setInterval(() => {
  if (fs.existsSync(release) || Date.now() - started > 60000) {
    clearInterval(poll)
    fs.rmSync(release, { force: true })
    process.stdin.on('data', () => {})
  }
}, 10)
setInterval(() => {}, 1000)
