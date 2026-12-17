#if canImport(Network)
import Foundation
import Network

/// Brings up iOS's Local Network alert on purpose and waits for the owner's answer, so the first
/// gateway dial never races it (Apple TN3179; PLAN item 11). It advertises a Bonjour service of its
/// own (`_angelos-probe._tcp`, declared in `NSBonjourServices` in `Support/Angelos-Info.plist`) and
/// browses for it: finding it means local network access is allowed, a browse refused by policy
/// means it is not. iOS shows the alert once per install; after that a probe only reads the setting,
/// which iOS has no API for. The Simulator has no alert: the browse simply finds the service.
@MainActor
final class LocalNetworkProbe {
    nonisolated static let serviceType = "_angelos-probe._tcp"
    /// `kDNSServiceErr_PolicyDenied`: the browse was refused because local network access is off.
    private nonisolated static let policyDenied: Int32 = -65570

    private var listener: NWListener?
    private var browser: NWBrowser?
    private var continuation: CheckedContinuation<Bool?, Never>?
    private var deadline: Task<Void, Never>?

    /// `true` allowed, `false` refused, `nil` no answer within `limit` (the alert still up with no
    /// tap, no network to browse on, or the probe could not start).
    func run(limit: Duration = .seconds(120)) async -> Bool? {
        guard continuation == nil else { return nil }
        return await withCheckedContinuation { continuation in
            self.continuation = continuation
            deadline = Task { [weak self] in
                try? await Task.sleep(for: limit)
                guard !Task.isCancelled else { return }
                self?.finish(nil)
            }
            start()
        }
    }

    private func start() {
        let name = UUID().uuidString
        let listener: NWListener
        do {
            listener = try NWListener(using: .tcp)
        } catch {
            finish(nil)
            return
        }
        listener.service = NWListener.Service(name: name, type: Self.serviceType)
        listener.newConnectionHandler = { connection in connection.cancel() }
        listener.stateUpdateHandler = { [weak self] state in
            if case .failed = state {
                Task { @MainActor in self?.finish(nil) }
            }
        }
        self.listener = listener

        let browser = NWBrowser(for: .bonjour(type: Self.serviceType, domain: nil), using: NWParameters())
        browser.stateUpdateHandler = { [weak self] state in
            switch state {
            case .waiting(let error):
                if case .dns(let code) = error, code == Self.policyDenied {
                    Task { @MainActor in self?.finish(false) }
                }
            case .failed:
                Task { @MainActor in self?.finish(nil) }
            default:
                break
            }
        }
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            let found = results.contains { result in
                if case .service(let service, _, _, _) = result.endpoint { return service == name }
                return false
            }
            if found {
                Task { @MainActor in self?.finish(true) }
            }
        }
        self.browser = browser

        listener.start(queue: .main)
        browser.start(queue: .main)
    }

    private func finish(_ allowed: Bool?) {
        guard let continuation else { return }
        self.continuation = nil
        deadline?.cancel()
        deadline = nil
        listener?.cancel()
        listener = nil
        browser?.cancel()
        browser = nil
        continuation.resume(returning: allowed)
    }
}
#endif
