// A loopback HyperDHT testnet (bootstrap nodes on 127.0.0.1 only, no public DHT) with one echo
// server, for tests/hub_echo.rs. The echo server binds every local interface, like the worklet's
// own DHT: that one offers this machine's LAN address too, and a server bound to 127.0.0.1 cannot
// answer it, so the stream timed out whenever that address won (about half the runs). Every
// address involved belongs to this machine. Prints the bootstrap list and the server's public key as one JSON line, then
// runs until its stdin closes.
//
//   node testnet-echo.cjs <p2p-worklet directory>
'use strict'

const path = require('path')

const modules = path.join(process.argv[2], 'node_modules')
const DHT = require(path.join(modules, 'hyperdht'))
const createTestnet = require(path.join(modules, 'hyperdht', 'testnet.js'))

async function main () {
  const testnet = await createTestnet(3)
  const node = testnet.createNode({ host: '0.0.0.0' })
  await node.ready()
  const keyPair = DHT.keyPair()
  const server = node.createServer((socket) => {
    socket.on('error', () => {})
    socket.pipe(socket)
  })
  await server.listen(keyPair)
  process.stdout.write(JSON.stringify({
    bootstrap: testnet.bootstrap.map((node) => `${node.host}:${node.port}`),
    server: keyPair.publicKey.toString('hex')
  }) + '\n')
  process.stdin.on('data', () => {})
  process.stdin.on('end', () => {
    testnet.destroy().finally(() => process.exit(0))
  })
}

main().catch((err) => {
  console.error(err)
  process.exit(1)
})
