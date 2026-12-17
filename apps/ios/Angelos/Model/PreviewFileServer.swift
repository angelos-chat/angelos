import Foundation
import HermesCore
import Observation

struct PreviewFileBinding: Equatable, Sendable {
    let ref: SessionRef, tabId: PreviewTab.ID, profile: String, token: String, root: PreviewRoot
    var entryPath: String
    let reloadToken: Int
}

@MainActor
final class PreviewLoadBudget {
    let limitBytes: Int
    private(set) var usedBytes = 0
    init(limitBytes: Int = PreviewFileServer.maxLoadBytes) { self.limitBytes = max(0, limitBytes) }
    func tryCharge(_ bytes: Int) -> Bool {
        guard bytes >= 0 else { return false }
        let (next, overflow) = usedBytes.addingReportingOverflow(bytes)
        guard !overflow, next <= limitBytes else { return false }
        usedBytes = next; return true
    }
}

struct PreviewSchemeResponse: Equatable, Sendable {
    let statusCode: Int, headers: [String: String], body: Data, isHead: Bool
    static func securityHeaders(contentType: String, contentLength: Int) -> [String: String] {
        ["Content-Type": contentType, "Content-Security-Policy": previewFileCsp(),
         "X-Content-Type-Options": "nosniff", "Cache-Control": "no-store", "Content-Length": "\(contentLength)"]
    }
    static func data(status: Int, contentType: String, body: Data, isHead: Bool) -> Self {
        Self(statusCode: status, headers: securityHeaders(contentType: contentType, contentLength: body.count),
             body: isHead ? Data() : body, isHead: isHead)
    }
    static func error(status: Int, body: String, isHead: Bool) -> Self {
        let bytes = Data(body.utf8)
        return Self(statusCode: status, headers: securityHeaders(contentType: "text/plain; charset=utf-8", contentLength: bytes.count),
                    body: isHead ? Data() : bytes, isHead: isHead)
    }
}

/// Pure-Swift, Linux-testable scheme server for `angelos-preview://<token>/...` (D2, D3).
/// ABA-safe live task map; `stop`/`close` drop late results with zero sink callbacks; core reads run
/// in unstructured `Task`s (never `Task.cancel`); 8 permits release only on read return; 30 s timeout
/// → 504; 16 MB/file and 32 MB/load budget reset per main-frame document; CSP + nosniff + no-store.
@MainActor
final class PreviewFileServer {
    nonisolated static let maxConcurrentReads = 8, maxFileBytes = 16 * 1024 * 1024
    nonisolated static let maxLoadBytes = 32 * 1024 * 1024, defaultTimeout: Duration = .seconds(30)
    typealias Reader = @Sendable (PreviewFileBinding, String) async throws -> FsImage
    typealias Reply = @MainActor (PreviewSchemeResponse) -> Void
    typealias LoadErrorHandler = @MainActor (_ isEntry: Bool, _ isRestRefusal: Bool, _ message: String) -> Void

    private struct LiveTask { let seq: UInt64; let reply: Reply; var timeoutTask: Task<Void, Never>? }
    private struct QueuedRequest {
        let taskKey: AnyHashable, seq: UInt64, binding: PreviewFileBinding, hostPath: String
        let isEntry: Bool, isHead: Bool, budget: PreviewLoadBudget
    }

    let token: String, root: PreviewRoot
    private(set) var currentEntryPath: String
    private(set) var isClosed = false
    private(set) var inFlightPermits = 0
    private let maxConcurrentReads: Int, maxFileBytes: Int, maxLoadBytes: Int, timeout: Duration
    private let bindingProvider: @MainActor () -> PreviewFileBinding?
    private let isGatewayLive: @MainActor () -> Bool
    private let reader: Reader
    private let onLoadError: LoadErrorHandler
    private var nextSeq: UInt64 = 1, liveTasks: [AnyHashable: LiveTask] = [:], waiters: [QueuedRequest] = []
    private var currentBudget: PreviewLoadBudget

    init(
        token: String, root: PreviewRoot, entryPath: String,
        bindingProvider: @escaping @MainActor () -> PreviewFileBinding?,
        isGatewayLive: @escaping @MainActor () -> Bool = { true },
        reader: @escaping Reader,
        onLoadError: @escaping LoadErrorHandler = { _, _, _ in },
        maxConcurrentReads: Int = PreviewFileServer.maxConcurrentReads,
        maxFileBytes: Int = PreviewFileServer.maxFileBytes,
        maxLoadBytes: Int = PreviewFileServer.maxLoadBytes,
        timeout: Duration = PreviewFileServer.defaultTimeout
    ) {
        self.token = token; self.root = root; self.currentEntryPath = entryPath
        self.bindingProvider = bindingProvider; self.isGatewayLive = isGatewayLive
        self.reader = reader; self.onLoadError = onLoadError
        self.maxConcurrentReads = max(1, maxConcurrentReads); self.maxFileBytes = max(0, maxFileBytes)
        self.maxLoadBytes = max(0, maxLoadBytes); self.timeout = timeout
        self.currentBudget = PreviewLoadBudget(limitBytes: max(0, maxLoadBytes))
    }

    var budgetUsedBytes: Int { currentBudget.usedBytes }

    func willStartMainFrameNavigation(url: String) {
        currentBudget = PreviewLoadBudget(limitBytes: maxLoadBytes); syncEntryPath(url: url)
    }

    func syncEntryPath(url: String) {
        if let path = previewFileRequestPath(root: root, token: token, mode: .customScheme, url: url) { currentEntryPath = path }
    }

    func start(taskKey: AnyHashable, url: String, method: String?, reply: @escaping Reply) {
        let upper = (method?.isEmpty == false ? method! : "GET").uppercased(), isHead = upper == "HEAD"
        if isClosed { reply(.error(status: 410, body: "Gone", isHead: isHead)); return }
        guard upper == "GET" || isHead else { reply(.error(status: 405, body: "Method Not Allowed", isHead: false)); return }
        guard let hostPath = previewFileRequestPath(root: root, token: token, mode: .customScheme, url: url) else {
            reply(.error(status: 403, body: "Forbidden", isHead: isHead)); return
        }
        guard isGatewayLive(), let binding = bindingProvider() else {
            reply(.error(status: 503, body: "Service Unavailable", isHead: isHead)); return
        }
        let isEntry = hostPath == currentEntryPath || hostPath == binding.entryPath
        let seq = nextSeq; nextSeq &+= 1
        let req = QueuedRequest(taskKey: taskKey, seq: seq, binding: binding, hostPath: hostPath,
                                isEntry: isEntry, isHead: isHead, budget: currentBudget)
        if let stale = liveTasks.removeValue(forKey: taskKey) {
            stale.timeoutTask?.cancel(); waiters.removeAll { $0.taskKey == taskKey && $0.seq == stale.seq }
        }
        let dur = timeout
        let timer = Task { [weak self] in
            do { try await Task.sleep(for: dur) } catch { return }
            self?.handleTimeout(taskKey: taskKey, seq: seq, isEntry: isEntry, isHead: isHead)
        }
        liveTasks[taskKey] = LiveTask(seq: seq, reply: reply, timeoutTask: timer)
        if inFlightPermits < maxConcurrentReads { launchRead(req) } else { waiters.append(req) }
    }

    func stop(taskKey: AnyHashable) {
        if let live = liveTasks.removeValue(forKey: taskKey) {
            live.timeoutTask?.cancel(); waiters.removeAll { $0.taskKey == taskKey && $0.seq == live.seq }
        }
    }

    @discardableResult
    func dropInFlightTasks() -> Bool {
        let hadLive = !liveTasks.isEmpty
        liveTasks.values.forEach { $0.timeoutTask?.cancel() }; liveTasks.removeAll(); waiters.removeAll()
        return hadLive
    }

    func close() { isClosed = true; dropInFlightTasks() }

    private func takeLiveTask(_ key: AnyHashable, expectedSeq: UInt64) -> LiveTask? {
        liveTasks[key]?.seq == expectedSeq ? liveTasks.removeValue(forKey: key) : nil
    }

    private func handleTimeout(taskKey: AnyHashable, seq: UInt64, isEntry: Bool, isHead: Bool) {
        waiters.removeAll { $0.taskKey == taskKey && $0.seq == seq }
        guard let live = takeLiveTask(taskKey, expectedSeq: seq) else { return }
        live.reply(.error(status: 504, body: "Gateway Timeout", isHead: isHead))
        if isEntry { onLoadError(true, false, "Timed out reading preview file.") }
    }

    private func launchRead(_ request: QueuedRequest) {
        inFlightPermits += 1
        let reader = self.reader
        // Unstructured Task: NEVER cancelled via `Task.cancel()` (D2).
        Task { [weak self] in
            let outcome: Result<FsImage, Error>
            do { outcome = .success(try await reader(request.binding, request.hostPath)) } catch { outcome = .failure(error) }
            await MainActor.run { self?.completeRead(request: request, outcome: outcome) }
        }
    }

    private func completeRead(request: QueuedRequest, outcome: Result<FsImage, Error>) {
        inFlightPermits = max(0, inFlightPermits - 1)
        pumpWaiters()
        guard let live = takeLiveTask(request.taskKey, expectedSeq: request.seq) else { return }
        live.timeoutTask?.cancel()
        switch outcome {
        case .success(let file):
            if file.data.count > maxFileBytes {
                live.reply(.error(status: 413, body: "Payload Too Large", isHead: request.isHead))
                onLoadError(request.isEntry, false, "The file is larger than 16 MB.")
            } else if !request.budget.tryCharge(file.data.count) {
                live.reply(.error(status: 413, body: "Payload Too Large", isHead: request.isHead))
                onLoadError(request.isEntry, false, "Preview load exceeded the 32 MB total asset limit.")
            } else {
                let ct = previewContentType(path: request.hostPath, gatewayMime: file.mimeType).headerValue
                live.reply(.data(status: 200, contentType: ct, body: file.data, isHead: request.isHead))
            }
        case .failure(let error):
            let (status, body, isRest, surface) = Self.mapReadError(error, isEntry: request.isEntry)
            live.reply(.error(status: status, body: body, isHead: request.isHead))
            if let surface { onLoadError(request.isEntry, isRest, surface) }
        }
    }

    private func pumpWaiters() {
        guard !isClosed else { waiters.removeAll(); return }
        while inFlightPermits < maxConcurrentReads, !waiters.isEmpty {
            let next = waiters.removeFirst()
            guard liveTasks[next.taskKey]?.seq == next.seq else { continue }
            guard isGatewayLive(), bindingProvider() != nil else {
                if let live = takeLiveTask(next.taskKey, expectedSeq: next.seq) {
                    live.timeoutTask?.cancel(); live.reply(.error(status: 503, body: "Service Unavailable", isHead: next.isHead))
                }
                continue
            }
            launchRead(next)
        }
    }

    private static func mapReadError(_ error: Error, isEntry: Bool) -> (Int, String, Bool, String?) {
        switch error {
        case HermesError.Rpc(let code, let message):
            let (s, b): (Int, String) = switch code {
            case 403: (403, "Forbidden"); case 404: (404, "Not Found"); case 413: (413, "Payload Too Large"); default: (502, "Bad Gateway")
            }
            return (s, b, false, (isEntry || s == 413) ? (s == 413 ? "The file is larger than 16 MB." : (message.isEmpty ? b : message)) : nil)
        case HermesError.Unavailable(let message):
            let isRest = isRequireRestError(error)
            return (isRest ? 403 : 503, isRest ? "Forbidden" : "Service Unavailable", isRest, message.isEmpty ? "Preview unavailable." : message)
        case HermesError.Timeout: return (504, "Gateway Timeout", false, isEntry ? "Timed out reading preview file." : nil)
        default: return (502, "Bad Gateway", false, isEntry ? error.hermesMessage : nil)
        }
    }

    static func isRequireRestError(_ error: Error) -> Bool {
        if case HermesError.Unavailable(let m) = error { return m.localizedCaseInsensitiveContains("REST API") }
        return false
    }
}

enum PreviewNavigationAction: Equatable, Sendable { case allow, block, openExternal(URL) }

enum PreviewNavigationPolicy {
    static let webKitErrorDomain = "WebKitErrorDomain", frameLoadInterruptedByPolicyChange = 102

    /// Routes BOTH main frames and subframes through core's `previewNavigationDecision` (D4) and blocks reserved origins.
    static func decideNavigation(
        origin: String, url: String, isMainFrame: Bool, isNewWindow: Bool, isUserGesture: Bool,
        gateways: [GatewayConfig], discoveredPorts: [UInt16] = []
    ) -> PreviewNavigationAction {
        guard !isReservedGatewayWebUrl(url: url, gateways: gateways, discovered: discoveredPorts) else { return .block }
        switch previewNavigationDecision(origin: origin, url: url, isMainFrame: isMainFrame, isUserGesture: isUserGesture) {
        case .allow: return isNewWindow ? .block : .allow
        case .block: return .block
        case .openInBrowser(let target):
            guard let safe = MarkdownLinks.safeURL(from: target) else { return .block }
            return .openExternal(safe)
        }
    }

    static func shouldAllowResponse(canShowMIMEType: Bool) -> Bool { canShowMIMEType }
    static func shouldIgnoreLoadError(domain: String, code: Int) -> Bool {
        code == NSURLErrorCancelled || (domain == webKitErrorDomain && code == frameLoadInterruptedByPolicyChange)
    }

    /// D8: prevents `updateUIView` from re-loading (and wiping history) after in-page navigation.
    static func shouldSkipReload(
        previousReloadToken: Int?, previousRequestedUrl: String?, currentReloadToken: Int,
        lastNavigatedUrl: String?, requestedUrl: String, fileToken: String?
    ) -> Bool {
        guard previousReloadToken == currentReloadToken else { return false }
        if previousRequestedUrl == requestedUrl { return true }
        guard let lastNavigatedUrl else { return false }
        if lastNavigatedUrl == requestedUrl { return true }
        guard let fileToken, requestedUrl.lowercased().hasPrefix("angelos-preview://"),
              lastNavigatedUrl.lowercased().hasPrefix("angelos-preview://") else { return false }
        if requestedUrl.contains("?") || requestedUrl.contains("#") { return lastNavigatedUrl == requestedUrl }
        let nav = previewFileRequestRelativePath(token: fileToken, mode: .customScheme, url: lastNavigatedUrl)
        return nav != nil && nav == previewFileRequestRelativePath(token: fileToken, mode: .customScheme, url: requestedUrl)
    }
}

@MainActor @Observable
final class PreviewWebViewController {
    var canGoBack = false
    var canGoForward = false
    @ObservationIgnored private var goBackAction: (@MainActor () -> Void)?
    @ObservationIgnored private var goForwardAction: (@MainActor () -> Void)?
    @ObservationIgnored private var ownerId: ObjectIdentifier?
    func attach(owner: AnyObject, canGoBack: Bool, canGoForward: Bool,
                goBack: @escaping @MainActor () -> Void, goForward: @escaping @MainActor () -> Void) {
        ownerId = ObjectIdentifier(owner); self.canGoBack = canGoBack; self.canGoForward = canGoForward
        goBackAction = goBack; goForwardAction = goForward
    }
    func updateHistory(owner: AnyObject, canGoBack: Bool, canGoForward: Bool) {
        guard ownerId == ObjectIdentifier(owner) else { return }; self.canGoBack = canGoBack; self.canGoForward = canGoForward
    }
    func detach(owner: AnyObject) {
        guard ownerId == ObjectIdentifier(owner) else { return }
        ownerId = nil; canGoBack = false; canGoForward = false; goBackAction = nil; goForwardAction = nil
    }
    func goBack() { goBackAction?() }
    func goForward() { goForwardAction?() }
}
