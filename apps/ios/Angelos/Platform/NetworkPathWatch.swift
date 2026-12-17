import Foundation

/// Platform-independent projection of `NWPath.Status` so reachability rules (including
/// `.requiresConnection` for on-demand VPNs) are tested in the Linux harness as well as on iOS.
enum NetworkPathStatus: Equatable, Sendable {
    case satisfied
    case requiresConnection
    case unsatisfied

    /// Only `.unsatisfied` blocks automatic redials; `.requiresConnection` (e.g. an on-demand VPN)
    /// stays dial-able so attempting a connection can bring the interface up.
    var allowsAutomaticRedial: Bool {
        self != .unsatisfied
    }
}

/// Pure state machine for `NetworkPathWatch`: turns raw `NWPathMonitor` reports into an initial
/// reachability seed (never dropped for the offline flag, never triggering a redial pass) and
/// deduplicated subsequent path-change notifications.
struct NetworkPathTracker: Equatable, Sendable {
    struct Snapshot: Equatable, Sendable {
        let status: NetworkPathStatus
        let interfaces: [String]
    }

    enum Event: Equatable, Sendable {
        case initial(NetworkPathStatus)
        case changed(NetworkPathStatus)
    }

    private(set) var last: Snapshot?

    mutating func receive(_ next: Snapshot) -> Event? {
        let previous = last
        last = next
        guard let previous else {
            return .initial(next.status)
        }
        return previous == next ? nil : .changed(next.status)
    }
}

#if canImport(Network)
import Network

extension NetworkPathStatus {
    init(_ status: NWPath.Status) {
        if status == .unsatisfied {
            self = .unsatisfied
        } else if status == .requiresConnection {
            self = .requiresConnection
        } else {
            self = .satisfied
        }
    }
}

/// Tells the app when the device's network starts or changes (Wi-Fi to cellular, another Wi-Fi,
/// an on-demand VPN `.requiresConnection`, back online, or offline `.unsatisfied`). The first
/// `NWPathMonitor` report is delivered as `.initial(status)` so the model seeds its offline flag
/// without triggering a redial pass; subsequent changes (when status or interfaces change) are
/// delivered as `.changed(status)` (`HermesAppModel.handleNetworkPathEvent`).
@MainActor
final class NetworkPathWatch {
    private let monitor = NWPathMonitor()
    private var started = false
    private var tracker = NetworkPathTracker()

    /// Start watching (once; the app's windows may each ask).
    func start(onEvent: @escaping @MainActor @Sendable (NetworkPathTracker.Event) -> Void) {
        guard !started else { return }
        started = true
        monitor.pathUpdateHandler = { [weak self] path in
            let next = NetworkPathTracker.Snapshot(
                status: NetworkPathStatus(path.status),
                interfaces: path.availableInterfaces.map(\.name)
            )
            // Delivered on the main queue (`start(queue: .main)` below).
            MainActor.assumeIsolated {
                guard let self, let event = self.tracker.receive(next) else { return }
                onEvent(event)
            }
        }
        monitor.start(queue: .main)
    }
}
#endif
