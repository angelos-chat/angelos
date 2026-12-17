#if canImport(AngelosBareKit)
import AngelosBareKit
import Foundation
import HermesCore

/// Thin adapter over `bare-kit-swift` v2.5.1 (`2061ef8b749fa9646737ed44d0c8acc703c9dcb0`), as the
/// retired Mac app had it; its signatures were checked there against upstream
/// `Sources/BareKit/{Worklet,IPC}.swift`:
/// - `Worklet.init(options:) throws` (`Worklet.swift:28`)
/// - `IPC.init(worklet:) throws` (`IPC.swift:23`, created before `start` per `WorkletTests.swift:25-28`)
/// - `Worklet.start(_ url: URL, source: Data? = nil, arguments: [String] = []) throws` (`Worklet.swift:77`)
/// - `IPC: AsyncSequence` with `Element == Data` (`IPC.swift:12-13,58-72`)
/// - `IPC.write(_ data: Data) async throws` (`IPC.swift:79`) throwing `BareKitError.{closed,peerClosed}` (`Worklet.swift:163-170`)
/// - `IPC.close()` (`IPC.swift:94`)
/// - `Worklet.suspend(linger: Int32 = -1)` (`Worklet.swift:130`), `resume()` (`Worklet.swift:135`),
///   `terminate()` (`Worklet.swift:148`), `wait() async -> Int32` (`Worklet.swift:157`).
private final class RealBareKitWorkletHandle: P2pWorkletHandle, @unchecked Sendable {
    private let worklet: Worklet
    private let ipc: IPC
    private let ipcIterator: IPC.AsyncIterator

    init(bundleURL: URL) throws {
        let source = try P2pWorkletBundle.load(from: bundleURL)
        var createdWorklet: Worklet?
        var createdIpc: IPC?
        do {
            let worklet = try Worklet()
            createdWorklet = worklet
            // Upstream bare-kit-swift creates `IPC(worklet:)` before `worklet.start(url)` so
            // `Bare.IPC` is attached before JS boots (`WorkletTests.swift:25-28`).
            let ipc = try IPC(worklet: worklet)
            createdIpc = ipc
            try worklet.start(bundleURL, source: source)
            self.worklet = worklet
            self.ipc = ipc
            self.ipcIterator = ipc.makeAsyncIterator()
        } catch {
            // Always release IPC & terminate Worklet on start/IPC failure so nothing leaks (Items G, L).
            createdIpc?.close()
            createdWorklet?.terminate()
            throw error
        }
    }

    func readNextChunk() async -> Data? {
        await ipcIterator.next()
    }

    func writeIpc(_ data: Data) async throws {
        do {
            try await ipc.write(data)
        } catch BareKitError.closed {
            throw P2pWorkletIpcWriteError.closed
        } catch BareKitError.peerClosed {
            throw P2pWorkletIpcWriteError.peerClosed
        } catch {
            throw P2pWorkletIpcWriteError.failed(error.localizedDescription)
        }
    }

    func closeIpc() {
        ipc.close()
    }

    func suspend(lingerMs: Int32) {
        worklet.suspend(linger: lingerMs)
    }

    func resume() {
        worklet.resume()
    }

    func terminate() {
        worklet.terminate()
    }

    func waitExit() async -> Int32 {
        await worklet.wait()
    }
}

/// The app's one P2P worklet (`p2p-worklet.bundle`, HyperDHT, from `scripts/build-p2p-worklet.sh
/// --target ios`) on Bare Kit's V8 engine (the `AngelosBareKit` package sets it).
/// The core starts it the first time a P2P gateway connects or an invite is redeemed, and suspends
/// and resumes it with the app (`HermesAppModel+P2p.swift`). Its native addons are frameworks in
/// the app (`scripts/embed-ios-p2p-worklet.sh`), which Bare loads by name.
final class BareKitP2pTransport: P2pWorkletTransportCore, @unchecked Sendable {
    init(bundle: Bundle = .main) {
        super.init(factory: {
            guard let url = bundle.url(forResource: "p2p-worklet", withExtension: "bundle") else {
                throw P2pTransportError.Unavailable(
                    message: "This build of Angelos has no P2P worklet (p2p-worklet.bundle). Build it with scripts/build-p2p-worklet.sh --target ios, then build the app again."
                )
            }
            return try RealBareKitWorkletHandle(bundleURL: url)
        })
    }
}
#endif
