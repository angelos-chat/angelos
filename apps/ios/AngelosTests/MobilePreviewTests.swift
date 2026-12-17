import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
final class MobilePreviewTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suiteName: String!
    private var manager: MultiGatewayManager!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("angelos-preview-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: configDir, withIntermediateDirectories: true)
        suiteName = "angelos.preview.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)!
        manager = try MultiGatewayManager(configDir: configDir.path)
        fake = FakeGatewayClient()
        fake.pauseManager = manager
        model = HermesAppModel(manager: manager, client: fake, defaults: defaults)
        model.previewTasks.statPollBaseMs = 20
        model.previewTasks.statPollMaxMs = 80
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suiteName)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func gateway(_ id: String = "g1", endpoint: String = "ws://10.0.0.5:8642/api/ws", mode: String = "remote") -> GatewayConfig {
        GatewayConfig(
            id: id, name: id, endpoint: endpoint, authToken: "tok", operatorName: "ops",
            isActive: true, mode: mode, sshHost: mode == "ssh" ? "box.example" : nil, sshUser: nil,
            sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        )
    }

    private func connect(_ id: String = "g1", endpoint: String = "ws://10.0.0.5:8642/api/ws") async throws {
        try manager.addGateway(config: gateway(id, endpoint: endpoint))
        model.reloadGateways()
        model.apply(.connection(gatewayId: id, status: .connected))
    }

    private func openChat(_ sessionId: String, on gatewayId: String = "g1", cwd: String? = "/srv/app") async -> (HermesAppModel.ChatTab.ID, SessionRef) {
        let ref = SessionRef(gatewayId: gatewayId, sessionId: sessionId)
        fake.defaultCwd = cwd ?? "/srv/app"
        model.openSession(gatewayId: gatewayId, sessionId: sessionId, profile: "default", title: sessionId)
        await eventually("history \(sessionId)") { model.sessions[ref]?.historyLoaded == true }
        if let cwd {
            model.apply(.session(ref, .info(info: SessionInfoUpdate(
                model: nil, provider: nil, reasoningEffort: nil, fast: nil, serviceTier: nil,
                approvalMode: nil, yolo: nil, running: nil, title: nil, cwd: cwd,
                profileName: nil, contextLength: nil
            ))))
        }
        let tabId = model.tabs.first { $0.ref == ref }!.id
        return (tabId, ref)
    }

    private func eventually(
        _ name: String,
        timeout: TimeInterval = 2.0,
        _ condition: () -> Bool
    ) async {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition(), Date() < deadline {
            try? await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertTrue(condition(), "timed out waiting for \(name)")
    }

    // MARK: - PreviewFileServer (D2, D3)

    func testFileServerHeadersMethodTokenRootAndGenericErrors() async throws {
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        let token = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"
        let root = PreviewRoot.project(root: "/srv/app", relativePath: "index.html")
        let binding = PreviewFileBinding(
            ref: ref, tabId: UUID(), profile: "default", token: token,
            root: root, entryPath: "/srv/app/index.html", reloadToken: 0
        )
        final class CallLog: @unchecked Sendable {
            private let lock = NSLock()
            private var items: [String] = []
            func append(_ v: String) { lock.withLock { items.append(v) } }
            var values: [String] { lock.withLock { items } }
        }
        let readerCalls = CallLog()
        let server = PreviewFileServer(
            token: token,
            root: root,
            entryPath: "/srv/app/index.html",
            bindingProvider: { binding },
            reader: { _, hostPath in
                readerCalls.append(hostPath)
                if hostPath.hasSuffix("missing.js") {
                    throw HermesError.Rpc(code: 404, message: "No such file /srv/app/missing.js")
                }
                return FsImage(path: hostPath, mimeType: "text/html", data: Data("<h1>ok</h1>".utf8))
            }
        )

        func assertSecurityHeaders(_ resp: PreviewSchemeResponse, _ label: String) {
            XCTAssertEqual(resp.headers["Content-Security-Policy"], previewFileCsp(), label)
            XCTAssertEqual(resp.headers["X-Content-Type-Options"], "nosniff", label)
            XCTAssertEqual(resp.headers["Cache-Control"], "no-store", label)
            XCTAssertNotNil(resp.headers["Content-Length"], label)
        }

        // POST → 405
        var r405: PreviewSchemeResponse?
        server.start(taskKey: "m1", url: "angelos-preview://\(token)/index.html", method: "POST") { r405 = $0 }
        let postResp = try XCTUnwrap(r405)
        XCTAssertEqual(postResp.statusCode, 405)
        assertSecurityHeaders(postResp, "405")

        // Wrong token & traversal → 403, zero reader calls
        var rToken: PreviewSchemeResponse?
        server.start(taskKey: "t1", url: "angelos-preview://11111111-2222-4333-8444-555555555555/index.html", method: "GET") { rToken = $0 }
        XCTAssertEqual(rToken?.statusCode, 403)
        assertSecurityHeaders(try XCTUnwrap(rToken), "wrong token")

        var rClimb: PreviewSchemeResponse?
        server.start(taskKey: "t2", url: "angelos-preview://\(token)/../etc/passwd", method: "GET") { rClimb = $0 }
        XCTAssertEqual(rClimb?.statusCode, 403)
        assertSecurityHeaders(try XCTUnwrap(rClimb), "traversal")
        XCTAssertTrue(readerCalls.values.isEmpty)

        // GET 200
        var r200: PreviewSchemeResponse?
        server.start(taskKey: "g1", url: "angelos-preview://\(token)/index.html", method: "GET") { r200 = $0 }
        await eventually("GET 200") { r200 != nil }
        let ok = try XCTUnwrap(r200)
        XCTAssertEqual(ok.statusCode, 200)
        XCTAssertEqual(ok.body, Data("<h1>ok</h1>".utf8))
        XCTAssertEqual(ok.headers["Content-Length"], "\(Data("<h1>ok</h1>".utf8).count)")
        XCTAssertTrue(ok.headers["Content-Type"]?.hasPrefix("text/html") == true)
        assertSecurityHeaders(ok, "200")

        // HEAD 200 has Content-Length and empty body
        var rHead: PreviewSchemeResponse?
        server.start(taskKey: "h1", url: "angelos-preview://\(token)/index.html", method: "HEAD") { rHead = $0 }
        await eventually("HEAD 200") { rHead != nil }
        let head = try XCTUnwrap(rHead)
        XCTAssertEqual(head.statusCode, 200)
        XCTAssertTrue(head.body.isEmpty)
        XCTAssertEqual(head.headers["Content-Length"], "\(Data("<h1>ok</h1>".utf8).count)")
        assertSecurityHeaders(head, "HEAD")

        // 404 body is generic (never leaks host path)
        var r404: PreviewSchemeResponse?
        server.start(taskKey: "nf", url: "angelos-preview://\(token)/missing.js", method: "GET") { r404 = $0 }
        await eventually("404") { r404 != nil }
        let nf = try XCTUnwrap(r404)
        XCTAssertEqual(nf.statusCode, 404)
        XCTAssertFalse(String(decoding: nf.body, as: UTF8.self).contains("/srv/app"))
        assertSecurityHeaders(nf, "404")

        // require_rest error → 403 + isRestRefusal == true (replies BEFORE onLoadError closes server)
        var restEvents: [String] = []
        weak var restServerWeak: PreviewFileServer?
        let restServer = PreviewFileServer(
            token: token,
            root: root,
            entryPath: "/srv/app/index.html",
            bindingProvider: { binding },
            reader: { _, _ in throw HermesError.Unavailable(message: "REST API access required") },
            onLoadError: { _, isRest, _ in
                XCTAssertTrue(isRest)
                restEvents.append("error")
                restServerWeak?.close()
            }
        )
        restServerWeak = restServer
        var rRest: PreviewSchemeResponse?
        restServer.start(taskKey: "rest", url: "angelos-preview://\(token)/index.html", method: "GET") { resp in
            XCTAssertFalse(restServer.isClosed, "reply must run before onLoadError closes server")
            restEvents.append("reply")
            rRest = resp
        }
        await eventually("rest 403") { rRest != nil }
        XCTAssertEqual(rRest?.statusCode, 403)
        XCTAssertEqual(restEvents, ["reply", "error"])
        XCTAssertTrue(restServer.isClosed)

        // Closed server → 410 synchronously without calling reader
        let callsBeforeClose = readerCalls.values.count
        server.close()
        var r410: PreviewSchemeResponse?
        server.start(taskKey: "c1", url: "angelos-preview://\(token)/index.html", method: "GET") { r410 = $0 }
        let gone = try XCTUnwrap(r410)
        XCTAssertEqual(gone.statusCode, 410)
        assertSecurityHeaders(gone, "410")
        XCTAssertEqual(readerCalls.values.count, callsBeforeClose)
    }

    func testFileServerBudgetsResetOnMainFrameNavigationAndCapSingleFile() async throws {
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        let token = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"
        let root = PreviewRoot.project(root: "/srv/app", relativePath: "p1.html")
        let binding = PreviewFileBinding(
            ref: ref, tabId: UUID(), profile: "default", token: token,
            root: root, entryPath: "/srv/app/p1.html", reloadToken: 0
        )
        var surfaced: [String] = []
        let server = PreviewFileServer(
            token: token,
            root: root,
            entryPath: "/srv/app/p1.html",
            bindingProvider: { binding },
            reader: { _, hostPath in
                if hostPath.hasSuffix("huge.bin") {
                    return FsImage(path: hostPath, mimeType: "application/octet-stream", data: Data(repeating: 1, count: 150))
                }
                return FsImage(path: hostPath, mimeType: "text/html", data: Data(repeating: 65, count: 80))
            },
            onLoadError: { _, _, msg in surfaced.append(msg) },
            maxFileBytes: 100,
            maxLoadBytes: 150
        )

        // >maxFileBytes → 413
        var bigResp: PreviewSchemeResponse?
        server.start(taskKey: "big", url: "angelos-preview://\(token)/huge.bin", method: "GET") { bigResp = $0 }
        await eventually("big 413") { bigResp != nil }
        XCTAssertEqual(bigResp?.statusCode, 413)
        XCTAssertTrue(surfaced.last?.contains("16 MB") == true)

        // Page 1 consumes 80/150; asset consumes another 80 → exceeds 150 → 413
        var p1: PreviewSchemeResponse?
        server.start(taskKey: "p1", url: "angelos-preview://\(token)/p1.html", method: "GET") { p1 = $0 }
        await eventually("p1") { p1 != nil }
        XCTAssertEqual(p1?.statusCode, 200)

        var a1: PreviewSchemeResponse?
        server.start(taskKey: "a1", url: "angelos-preview://\(token)/a1.js", method: "GET") { a1 = $0 }
        await eventually("a1") { a1 != nil }
        XCTAssertEqual(a1?.statusCode, 413)
        XCTAssertTrue(surfaced.last?.contains("32 MB") == true)

        // Same-tab sibling main-frame navigation resets the cumulative budget (D3)
        server.willStartMainFrameNavigation(url: "angelos-preview://\(token)/p2.html")
        XCTAssertEqual(server.budgetUsedBytes, 0)
        XCTAssertEqual(server.currentEntryPath, "/srv/app/p2.html")

        var p2: PreviewSchemeResponse?
        server.start(taskKey: "p2", url: "angelos-preview://\(token)/p2.html", method: "GET") { p2 = $0 }
        await eventually("p2") { p2 != nil }
        XCTAssertEqual(p2?.statusCode, 200)
    }

    func testFileServerDropsLateResultsAfterStopOrCloseAndHoldsPermitUntilReturn() async throws {
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        let token = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"
        let root = PreviewRoot.project(root: "/srv/app", relativePath: "index.html")
        let binding = PreviewFileBinding(
            ref: ref, tabId: UUID(), profile: "default", token: token,
            root: root, entryPath: "/srv/app/index.html", reloadToken: 0
        )

        final class GateBox: @unchecked Sendable {
            private let lock = NSLock()
            private var gates: [String: CheckedContinuation<FsImage, Error>] = [:]
            private(set) var started: [String] = []

            func wait(_ path: String) async throws -> FsImage {
                try await withCheckedThrowingContinuation { cont in
                    lock.withLock {
                        started.append(path)
                        gates[path] = cont
                    }
                }
            }

            func hasStarted(_ path: String) -> Bool {
                lock.withLock { started.contains(path) }
            }

            func finish(_ path: String, data: Data = Data("ok".utf8)) {
                let cont = lock.withLock { gates.removeValue(forKey: path) }
                cont?.resume(returning: FsImage(path: path, mimeType: "text/html", data: data))
            }
        }

        let gate = GateBox()
        let server = PreviewFileServer(
            token: token,
            root: root,
            entryPath: "/srv/app/index.html",
            bindingProvider: { binding },
            reader: { _, path in try await gate.wait(path) },
            maxConcurrentReads: 2
        )

        var replies: [String: PreviewSchemeResponse] = [:]
        server.start(taskKey: "k1", url: "angelos-preview://\(token)/1.js", method: "GET") { replies["k1"] = $0 }
        server.start(taskKey: "k2", url: "angelos-preview://\(token)/2.js", method: "GET") { replies["k2"] = $0 }
        server.start(taskKey: "k3", url: "angelos-preview://\(token)/3.js", method: "GET") { replies["k3"] = $0 }

        await eventually("first 2 started") {
            gate.hasStarted("/srv/app/1.js") && gate.hasStarted("/srv/app/2.js")
        }
        XCTAssertEqual(server.inFlightPermits, 2)
        XCTAssertFalse(gate.hasStarted("/srv/app/3.js"), "3rd waits for a permit")

        // Stopping k1 removes it from liveTasks, does NOT release its permit until Rust returns (D2)
        server.stop(taskKey: "k1")
        XCTAssertEqual(server.inFlightPermits, 2)
        XCTAssertFalse(gate.hasStarted("/srv/app/3.js"), "permit stays held while k1 read is still in flight")

        // Reuse exact same taskKey "k1" (ABA guard) while old read is still in flight
        server.start(taskKey: "k1", url: "angelos-preview://\(token)/4.js", method: "GET") { replies["k1-new"] = $0 }

        // Old k1 finishes: late result MUST be dropped (no callback to stopped k1, no clobber of k1-new),
        // and NOW permit releases so k3 starts.
        gate.finish("/srv/app/1.js")
        await eventually("k3 started after k1 returned") { gate.hasStarted("/srv/app/3.js") }
        XCTAssertNil(replies["k1"], "stopped task must receive zero callbacks")
        XCTAssertNil(replies["k1-new"], "ABA guard protects reused key from old result")

        gate.finish("/srv/app/2.js")
        await eventually("k2 and 4.js started") { replies["k2"] != nil && gate.hasStarted("/srv/app/4.js") }
        gate.finish("/srv/app/3.js")
        await eventually("k3 finished") { replies["k3"]?.statusCode == 200 }

        // Close while 4.js is in flight: late completion delivers zero callbacks
        server.close()
        gate.finish("/srv/app/4.js")
        await eventually("permits drained") { server.inFlightPermits == 0 }
        XCTAssertNil(replies["k1-new"], "closed server drops late result with zero callbacks")
    }

    func testFileServerTimeoutAnswers504AndDropsLateResult() async throws {
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        let token = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"
        let root = PreviewRoot.exactFile(path: "/tmp/a.html", filename: "a.html")
        let binding = PreviewFileBinding(
            ref: ref, tabId: UUID(), profile: "default", token: token,
            root: root, entryPath: "/tmp/a.html", reloadToken: 0
        )
        var callbackCount = 0
        var lastStatus: Int?
        var errors: [String] = []
        var order: [String] = []
        let server = PreviewFileServer(
            token: token,
            root: root,
            entryPath: "/tmp/a.html",
            bindingProvider: { binding },
            reader: { _, path in
                try? await Task.sleep(for: .milliseconds(120))
                return FsImage(path: path, mimeType: "text/html", data: Data("late".utf8))
            },
            onLoadError: { _, _, msg in errors.append(msg); order.append("error") },
            timeout: .milliseconds(30)
        )

        server.start(taskKey: "slow", url: "angelos-preview://\(token)/a.html", method: "GET") { resp in
            callbackCount += 1
            lastStatus = resp.statusCode
            order.append("reply")
        }
        await eventually("504 timeout") { lastStatus == 504 }
        try? await Task.sleep(for: .milliseconds(160))
        XCTAssertEqual(callbackCount, 1, "late result after 504 must be dropped")
        XCTAssertEqual(server.inFlightPermits, 0, "permit released once slow read returned")
        XCTAssertTrue(errors.first?.contains("Timed out") == true)
        XCTAssertEqual(order, ["reply", "error"])
    }

    // MARK: - Navigation Policy (D4, D8)

    func testNavigationPolicyRoutesSubframesThroughCoreAndBlocksReservedAndDownloads() async {
        let token = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"
        let fileOrigin = previewFileOrigin(token: token, mode: .customScheme)!
        let gw = gateway("g1", endpoint: "https://gw.example.com:8642/api/ws")

        // File origin: same-origin main frame allowed; ALL subframes blocked (frame-src 'none')
        XCTAssertEqual(
            PreviewNavigationPolicy.decideNavigation(
                origin: fileOrigin, url: "\(fileOrigin)/page2.html",
                isMainFrame: true, isNewWindow: false, isUserGesture: true, gateways: [gw]
            ),
            .allow
        )
        XCTAssertEqual(
            PreviewNavigationPolicy.decideNavigation(
                origin: fileOrigin, url: "https://cdn.example.com/embed",
                isMainFrame: false, isNewWindow: false, isUserGesture: true, gateways: [gw]
            ),
            .block
        )
        // Cross-origin user tap → openExternal; non-gesture → block; reserved gateway origin → block
        XCTAssertEqual(
            PreviewNavigationPolicy.decideNavigation(
                origin: fileOrigin, url: "https://docs.example.org/guide",
                isMainFrame: true, isNewWindow: false, isUserGesture: true, gateways: [gw]
            ),
            .openExternal(URL(string: "https://docs.example.org/guide")!)
        )
        XCTAssertEqual(
            PreviewNavigationPolicy.decideNavigation(
                origin: fileOrigin, url: "https://docs.example.org/guide",
                isMainFrame: true, isNewWindow: false, isUserGesture: false, gateways: [gw]
            ),
            .block
        )
        XCTAssertEqual(
            PreviewNavigationPolicy.decideNavigation(
                origin: fileOrigin, url: "https://gw.example.com:8642/dashboard",
                isMainFrame: true, isNewWindow: false, isUserGesture: true, gateways: [gw]
            ),
            .block
        )
        // Web origin: subframe to another loopback port OR reserved gateway origin blocked
        XCTAssertEqual(
            PreviewNavigationPolicy.decideNavigation(
                origin: "http://127.0.0.1:5173", url: "http://127.0.0.1:8642/secret",
                isMainFrame: false, isNewWindow: false, isUserGesture: false, gateways: [gw]
            ),
            .block
        )
        XCTAssertEqual(
            PreviewNavigationPolicy.decideNavigation(
                origin: "https://app.example.com", url: "https://gw.example.com:8642/api/status",
                isMainFrame: false, isNewWindow: false, isUserGesture: false, gateways: [gw]
            ),
            .block
        )
        // Downloads blocked & -999 / WebKit 102 ignored
        XCTAssertFalse(PreviewNavigationPolicy.shouldAllowResponse(canShowMIMEType: false))
        XCTAssertTrue(PreviewNavigationPolicy.shouldAllowResponse(canShowMIMEType: true))
        XCTAssertTrue(PreviewNavigationPolicy.shouldIgnoreLoadError(domain: NSURLErrorDomain, code: NSURLErrorCancelled))
        XCTAssertTrue(PreviewNavigationPolicy.shouldIgnoreLoadError(domain: "WebKitErrorDomain", code: 102))
        XCTAssertFalse(PreviewNavigationPolicy.shouldIgnoreLoadError(domain: NSURLErrorDomain, code: NSURLErrorTimedOut))

        // D8 same-target reload guard
        XCTAssertTrue(PreviewNavigationPolicy.shouldSkipReload(
            previousReloadToken: 1,
            previousRequestedUrl: "\(fileOrigin)/index.html",
            currentReloadToken: 1,
            lastNavigatedUrl: "\(fileOrigin)/page2.html",
            requestedUrl: "\(fileOrigin)/page2.html",
            fileToken: token
        ))
        XCTAssertFalse(PreviewNavigationPolicy.shouldSkipReload(
            previousReloadToken: 1,
            previousRequestedUrl: "\(fileOrigin)/page2.html",
            currentReloadToken: 2,
            lastNavigatedUrl: "\(fileOrigin)/page2.html",
            requestedUrl: "\(fileOrigin)/page2.html",
            fileToken: token
        ))
    }

    // MARK: - Model Lifecycle: Hidden, Pause, Background, Require-REST (D3, D5, D6)

    func testHiddenPausedAndBackgroundTabsDoZeroWorkAndResumeCleanly() async throws {
        try await connect()
        fake.putInProject(["s1"], folders: ["/srv/app"])
        fake.textFiles["/srv/app/index.html"] = "<h1>v1</h1>"
        fake.statStamps["/srv/app/index.html"] = "v1"
        let (tabId, ref) = await openChat("s1")

        // On chat screen (Workspace not on screen): hidden tab does zero work
        model.showingChats([tabId], onScreen: tabId, workspaceOnScreen: nil, window: "w1")
        model.openPreview(ref, source: "/srv/app/index.html", reveal: false, provenance: .file)
        try? await Task.sleep(for: .milliseconds(50))
        XCTAssertTrue(fake.calls("fsStat").isEmpty, "hidden tab runs zero stats")
        XCTAssertTrue(fake.calls("fsReadFile").isEmpty, "hidden tab runs zero reads")
        XCTAssertTrue(fake.calls("fsReadText").isEmpty)

        // Show Workspace on Preview pane → baseline stat runs with confined project root (never `/`)
        model.showWorkspacePane(.preview)
        model.showingChats([tabId], onScreen: nil, workspaceOnScreen: tabId, window: "w1")
        await eventually("baseline loaded") { model.rail.previews[ref]?.selected?.page?.value != nil }
        let tab = try XCTUnwrap(model.rail.previews[ref]?.selected)
        let token = try XCTUnwrap(tab.fileToken)
        XCTAssertNotNil(model.previewFileBinding(token: token))
        XCTAssertTrue(fake.calls("fsStat").allSatisfy { !$0.contains(" / ") })

        // Backgrounding stops polling and suspends binding; foreground return restores & catches edit
        model.setAppActive(false)
        XCTAssertNil(model.previewFileBinding(token: token))
        let statsAtBg = fake.calls("fsStat").count
        try? await Task.sleep(for: .milliseconds(70))
        XCTAssertEqual(fake.calls("fsStat").count, statsAtBg, "no polling while backgrounded")

        let reloadBefore = tab.reloadToken
        fake.statStamps["/srv/app/index.html"] = "v2"
        model.setAppActive(true)
        await eventually("reloaded after foreground edit") {
            (model.rail.previews[ref]?.selected?.reloadToken ?? 0) > reloadBefore
        }
        XCTAssertNotNil(model.previewFileBinding(token: token))

        // Pause gateway → stops stat watch, drops binding, refuses reload
        _ = try model.setGatewayPaused(id: "g1", paused: true)
        XCTAssertNil(model.previewFileBinding(token: token))
        let statsAtPause = fake.calls("fsStat").count
        let reloadAtPause = model.rail.previews[ref]?.selected?.reloadToken ?? 0
        model.reloadPreview(ref, id: tab.id)
        try? await Task.sleep(for: .milliseconds(70))
        XCTAssertEqual(fake.calls("fsStat").count, statsAtPause, "no polling while paused")
        XCTAssertEqual(model.rail.previews[ref]?.selected?.reloadToken, reloadAtPause, "reload ignored while paused")

        // Resume + reconnect → fresh baseline stat runs
        _ = try model.setGatewayPaused(id: "g1", paused: false)
        model.apply(.connection(gatewayId: "g1", status: .connected))
        await eventually("resumed baseline") { fake.calls("fsStat").count > statsAtPause }
        XCTAssertNotNil(model.previewFileBinding(token: token))

        // require_rest refusal surfaces error and stops polling
        fake.noRestGateways = ["g1"]
        await eventually("restRefused") { model.rail.previews[ref]?.selected?.restRefused == true }
        let statsAfterRefusal = fake.calls("fsStat").count
        try? await Task.sleep(for: .milliseconds(70))
        XCTAssertEqual(fake.calls("fsStat").count, statsAfterRefusal, "require_rest stops polling")
    }

    // MARK: - Root Reconcile & On-Demand Project Load (D6)

    func testExactFileTabLoadsProjectsOnDemandAndReconcilesToProjectRoot() async throws {
        try await connect()
        fake.putInProject(["s1"], folders: ["/srv/app"])
        fake.textFiles["/srv/app/index.html"] = "<h1>Hi</h1>"
        fake.statStamps["/srv/app/index.html"] = "v1"
        let (tabId, ref) = await openChat("s1")

        // Projects not loaded yet → starts as ExactFile
        model.showingChats([tabId], onScreen: tabId, workspaceOnScreen: nil, window: "w1")
        model.openPreview(ref, source: "/srv/app/index.html", reveal: false, provenance: .file)
        let initial = try XCTUnwrap(model.rail.previews[ref]?.selected)
        XCTAssertEqual(initial.fileRoot, .exactFile(path: "/srv/app/index.html", filename: "index.html"))

        // Making Preview visible triggers on-demand project load + root reconciliation to Project
        model.showWorkspacePane(.preview)
        model.showingChats([tabId], onScreen: nil, workspaceOnScreen: tabId, window: "w1")
        await eventually("upgraded to project root") {
            model.rail.previews[ref]?.selected?.fileRoot == .project(root: "/srv/app", relativePath: "index.html")
        }
        let upgraded = try XCTUnwrap(model.rail.previews[ref]?.selected)
        XCTAssertGreaterThan(upgraded.reloadToken, initial.reloadToken, "root upgrade bumps reloadToken to recreate WKWebView")
    }

    // MARK: - Sibling Navigation (D6, D8)

    func testSiblingMarkdownNavigationReadsTextWhenStatFails() async throws {
        try await connect()
        fake.putInProject(["s1"], folders: ["/srv/app"])
        fake.textFiles["/srv/app/index.html"] = "<a href='notes.md'>Notes</a>"
        fake.textFiles["/srv/app/notes.md"] = "# Notes"
        let (tabId, ref) = await openChat("s1")
        await model.refreshProjectTree(ProfileScope(gatewayId: "g1", profile: "default"))
        model.showWorkspacePane(.preview)
        model.showingChats([tabId], onScreen: nil, workspaceOnScreen: tabId, window: "w1")
        model.openPreview(ref, source: "/srv/app/index.html", reveal: false, provenance: .file)
        await eventually("index loaded") { model.rail.previews[ref]?.selected?.page?.value != nil }
        let tab = try XCTUnwrap(model.rail.previews[ref]?.selected)
        let token = try XCTUnwrap(tab.fileToken)
        XCTAssertNotNil(model.previewFileBinding(token: token))
        fake.fail["fsStat"] = .Rpc(code: 404, message: "Missing stat route")
        model.onPreviewPageFinished(ref, id: tab.id, loadedUrl: "angelos-preview://\(token)/notes.md")
        XCTAssertNil(model.previewFileBinding(token: token))
        await eventually("native Markdown loaded") {
            guard case .loaded(.text(let text, _))? = model.rail.previews[ref]?.files[tab.id]?.content else { return false }
            return text.text == "# Notes"
        }
        let updated = try XCTUnwrap(model.rail.previews[ref]?.selected)
        XCTAssertEqual(updated.fileKind, .markdown)
        XCTAssertTrue(updated.mode == .preview && !updated.usesWebView)
        XCTAssertTrue(fake.calls("fsStat").contains("fsStat g1 /srv/app /srv/app/notes.md"))
    }

    func testSiblingNavigationUpdatesLogicalAddressCopySourceAndStatWatchWithoutReload() async throws {
        try await connect()
        fake.putInProject(["s1"], folders: ["/srv/app"])
        fake.textFiles["/srv/app/index.html"] = "<h1>Page 1</h1>"
        fake.textFiles["/srv/app/page2.html"] = "<h1>Page 2</h1>"
        fake.statStamps["/srv/app/index.html"] = "p1-v1"
        fake.statStamps["/srv/app/page2.html"] = "p2-v1"
        let (tabId, ref) = await openChat("s1")
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        await model.refreshProjectTree(scope)

        model.showWorkspacePane(.preview)
        model.showingChats([tabId], onScreen: nil, workspaceOnScreen: tabId, window: "w1")
        model.openPreview(ref, source: "/srv/app/index.html", reveal: false, provenance: .file)
        await eventually("index loaded") { model.rail.previews[ref]?.selected?.page?.value != nil }

        let before = try XCTUnwrap(model.rail.previews[ref]?.selected)
        let token = try XCTUnwrap(before.fileToken)
        let reloadBefore = before.reloadToken

        // User taps <a href="page2.html"> while an index.html stat is in flight (StatKey includes filePath)
        model.reconcilePreviewStat(ref)
        model.onPreviewPageFinished(ref, id: before.id, loadedUrl: "angelos-preview://\(token)/page2.html")
        XCTAssertEqual(model.previewTasks.activeStatTarget?.filePath, "/srv/app/page2.html")
        let after = try XCTUnwrap(model.rail.previews[ref]?.selected)
        XCTAssertEqual(after.displayAddress, "/srv/app/page2.html")
        XCTAssertEqual(after.barAddress, "page2.html")
        XCTAssertEqual(after.reloadToken, reloadBefore, "sibling nav must NOT bump reloadToken (preserves Back history)")
        XCTAssertEqual(model.previewFileBinding(token: token)?.entryPath, "/srv/app/page2.html")

        // Stat watch now follows page2.html
        await eventually("page2 stat captured") {
            fake.calls("fsStat").contains("fsStat g1 /srv/app /srv/app/page2.html")
                && model.rail.previews[ref]?.selected?.watch?.stamp == "p2-v1"
        }

        // Source toggle reads page2.html under project root (not index.html, never `/`)
        model.setPreviewMode(ref, id: after.id, mode: .source)
        await eventually("page2 source loaded") {
            if case .loaded(.text(let text, _))? = model.rail.previews[ref]?.files[after.id]?.content {
                return text.text == "<h1>Page 2</h1>"
            }
            return false
        }
        XCTAssertEqual(fake.calls("fsReadText").last, "fsReadText g1 /srv/app /srv/app/page2.html")
    }

    // MARK: - Reveal, PreviewClose, and Entry Routing (D5, D6, D7)

    func testPreviewOpenRevealAndPreviewCloseGating() async throws {
        try await connect()
        let (tabA, refA) = await openChat("a")
        let (tabB, refB) = await openChat("b")

        // Chat A is on screen: agent PreviewOpen for B adds tab quietly without stealing focus
        model.showingChats([tabA, tabB], onScreen: tabA, workspaceOnScreen: nil, window: "w1")
        model.apply(.session(refB, .previewOpen(url: "https://example.com/b", label: "B")))
        XCTAssertEqual(model.rail.previews[refB]?.tabs.count, 1)
        XCTAssertNil(model.workspaceToShow, "background chat must not steal focus")

        // Pending approval on chat A suppresses reveal (tab still added quietly)
        model.apply(.session(refA, .approvalRequested(prompt: ApprovalPrompt(
            promptId: "p1", executionGeneration: nil, command: "rm -rf /tmp/x",
            description: "run", choices: ["once", "deny"], replayed: false
        ))))
        model.apply(.session(refA, .previewOpen(url: "https://example.com/a1", label: "A1")))
        XCTAssertEqual(model.rail.previews[refA]?.tabs.count, 1)
        XCTAssertNil(model.workspaceToShow, "never push Workspace over a pending approval prompt")

        // Settle approval → PreviewOpen now reveals Workspace on window w1
        model.apply(.session(refA, .promptSettled(promptId: "p1")))
        model.apply(.session(refA, .previewOpen(url: "https://example.com/a2", label: "A2")))
        XCTAssertEqual(model.workspaceToShow?.tabId, tabA)
        XCTAssertEqual(model.workspaceToShow?.window, "w1")
        XCTAssertEqual(model.workspacePane, .preview)

        // Secure input prompt also suppresses reveal (D5)
        model.workspaceToShow = nil
        model.apply(.session(refA, .sudoRequested(prompt: SudoPrompt(
            requestId: "su1", command: "sudo ls", replayed: false
        ))))
        model.apply(.session(refA, .previewOpen(url: "https://example.com/a3", label: "A3")))
        XCTAssertNil(model.workspaceToShow, "never push Workspace over secure input")
        model.apply(.session(refA, .promptSettled(promptId: "su1")))

        // Workspace covers chat A (`onScreen == nil`, `workspaceOnScreen == tabA`): PreviewClose still works (D5)
        model.showingChats([tabA, tabB], onScreen: nil, workspaceOnScreen: tabA, window: "w1")
        XCTAssertNil(model.selectedTab)
        model.apply(.session(refA, .previewClose(url: "")))
        XCTAssertEqual(model.rail.previews[refA]?.tabs.count, 0)
    }

    func testMarkdownModesAreNativeAndPerTab() async throws {
        try await connect(endpoint: "https://gw.example.com:8642/api/ws")
        let (tabId, ref) = await openChat("s1")
        model.showWorkspacePane(.preview)
        model.showingChats([tabId], onScreen: nil, workspaceOnScreen: tabId, window: "w1")
        let target = model.target(ref, profile: "default", title: "S1")
        let file = MessageFile(path: "/srv/app/a.md", name: "a.md", kind: .document)
        let result = await model.openMessageFile(target, file)
        XCTAssertEqual(result, .shown)
        let tab = try XCTUnwrap(model.rail.previews[ref]?.selected)
        XCTAssertEqual(tab.fileKind, .markdown)
        XCTAssertTrue(tab.canToggleSource)
        XCTAssertEqual(tab.mode, .preview)
        XCTAssertFalse(tab.usesWebView)
        model.setPreviewMode(ref, id: tab.id, mode: .source)
        model.openPreview(ref, source: "/srv/app/index.html", reveal: true, provenance: .file)
        let html = try XCTUnwrap(model.rail.previews[ref]?.selected)
        XCTAssertTrue(html.usesWebView && html.canToggleSource)
        model.openPreview(ref, source: "/srv/app/a.txt", reveal: true, provenance: .file)
        let txt = try XCTUnwrap(model.rail.previews[ref]?.selected)
        XCTAssertFalse(txt.canToggleSource)
        model.openPreview(ref, source: file.path, reveal: true, provenance: .file)
        XCTAssertEqual(model.rail.previews[ref]?.selected?.id, tab.id)
        XCTAssertEqual(model.rail.previews[ref]?.selected?.mode, .source)
        model.setPreviewMode(ref, id: tab.id, mode: .preview)
        XCTAssertEqual(model.rail.previews[ref]?.selected?.mode, .preview)

        let large = "/srv/app/large.mdown"
        fake.textFiles[large] = "# Start"
        fake.truncatedFiles.insert(large)
        model.openPreview(ref, source: large, reveal: true, provenance: .file)
        await eventually("truncated Markdown") { model.rail.previews[ref]?.selected?.markdownTruncated == true }
        let capped = try XCTUnwrap(model.rail.previews[ref]?.selected)
        XCTAssertTrue(capped.showsSource)
        XCTAssertFalse(capped.canToggleSource)
    }

    func testEntryRoutingForHtmlSvgCardsBinariesReservedUrlsAndMarkdownLinks() async throws {
        try await connect(endpoint: "https://gw.example.com:8642/api/ws")
        fake.images["/srv/app/pic.png"] = Data([0x89, 0x50, 0x4E, 0x47])
        let (_, ref) = await openChat("s1")
        let t = model.target(ref, profile: "default", title: "S1")

        // HTML & SVG cards skip root-`/` probes (D6) and route to Preview before .image/.document (D7)
        let html = MessageFile(path: "/srv/app/page.html", name: "page.html", kind: .document)
        let svg = MessageFile(path: "/srv/app/chart.svg", name: "chart.svg", kind: .image)
        let png = MessageFile(path: "/srv/app/pic.png", name: "pic.png", kind: .image)

        let htmlGone = await model.messageFileIsGone(t, html)
        let svgThumb = await model.messageImage(t, svg)
        XCTAssertFalse(htmlGone)
        XCTAssertNil(svgThumb)
        XCTAssertTrue(fake.calls("fsReadText").isEmpty, "no root-/ probe for HTML")
        XCTAssertTrue(fake.calls("fsReadImage").isEmpty, "no root-/ thumbnail probe for SVG")

        let htmlOpen = await model.openMessageFile(t, html)
        let svgOpen = await model.openMessageFile(t, svg)
        XCTAssertEqual(htmlOpen, .shown)
        XCTAssertEqual(svgOpen, .shown)
        XCTAssertNil(model.rail.openFile, "HTML/SVG go to Preview, not FileViewerSheet")
        XCTAssertEqual(model.rail.previews[ref]?.tabs.map(\.displayAddress), ["/srv/app/page.html", "/srv/app/chart.svg"])

        // PNG tap stays in native viewer; explicit "Open in Preview" opens in WKWebView without Source toggle (D7)
        let pngOpen = await model.openMessageFile(t, png)
        XCTAssertEqual(pngOpen, .shown)
        XCTAssertEqual(model.rail.openFile?.path, "/srv/app/pic.png")
        model.openMessageFileInPreview(t, png)
        let pngTab = try XCTUnwrap(model.rail.previews[ref]?.selected)
        XCTAssertEqual(pngTab.fileKind, .binaryRenderable)
        XCTAssertTrue(pngTab.usesWebView)
        XCTAssertFalse(pngTab.canToggleSource)

        // Reserved gateway origin becomes an Unsupported refusal tab
        model.openPreview(ref, source: "https://gw.example.com:8642/api/status", reveal: false)
        guard case .unsupported? = model.rail.previews[ref]?.selected?.target else {
            return XCTFail("reserved gateway port must be refused")
        }

        // Markdown link sanitization keeps preview links and strips unsafe / spoofed internal links
        var attr = AttributedString()
        for (label, raw) in [
            ("file", "dist/index.html"),
            ("media", "#media:/srv/app/chart.svg"),
            ("preview", "#preview:http://localhost:5173"),
            ("spoof", "angelos-md://file?target=/etc/passwd"),
            ("bad", "file:///etc/passwd"),
        ] {
            var run = AttributedString(label + " ")
            run.link = URL(string: raw)
            attr.append(run)
        }
        let cleaned = MarkdownLinks.stripDisallowedLinks(attr)
        let decoded = cleaned.runs.compactMap { $0.link }.compactMap { MarkdownLinks.decodeInternalLink($0) }
        XCTAssertEqual(decoded, [
            .previewFile("dist/index.html"),
            .previewFile("/srv/app/chart.svg"),
            .previewAddress("http://localhost:5173"),
        ])

        // Non-loopback `#preview:` goes through TrustedLinks prompt before opening Preview
        model.openMarkdownPreviewAddress(ref, raw: "https://untrusted.example.org/app")
        XCTAssertEqual(model.pendingChatLink?.site, "untrusted.example.org")
    }

    func testStatBackoffMissingFileReappearingAndToolCompleteReconcile() async throws {
        try await connect()
        fake.putInProject(["s1"], folders: ["/srv/app"])
        let (tabId, ref) = await openChat("s1")
        await model.refreshProjectTree(ProfileScope(gatewayId: "g1", profile: "default"))

        // File does not exist yet → baseline stat gets 404, backs off to maxMs, page still loads
        model.showWorkspacePane(.preview)
        model.showingChats([tabId], onScreen: nil, workspaceOnScreen: tabId, window: "w1")
        model.openPreview(ref, source: "/srv/app/later.html", reveal: false, provenance: .file)
        await eventually("backoff reached max") {
            model.rail.previews[ref]?.selected?.watch?.backoffMs == 80
                && model.rail.previews[ref]?.selected?.watch?.missedBaseline == true
        }
        let reloadBeforeAppear = model.rail.previews[ref]?.selected?.reloadToken ?? 0

        // File appears → next poll triggers .changed reload and resets backoff to baseMs (20)
        fake.textFiles["/srv/app/later.html"] = "<h1>Appeared</h1>"
        fake.statStamps["/srv/app/later.html"] = "stamp-1"
        await eventually("reloaded when file appeared") {
            (model.rail.previews[ref]?.selected?.reloadToken ?? 0) > reloadBeforeAppear
                && model.rail.previews[ref]?.selected?.watch?.backoffMs == 20
        }

        // File-changing toolComplete triggers immediate stat reconcile
        let reloadBeforeTool = model.rail.previews[ref]?.selected?.reloadToken ?? 0
        fake.statStamps["/srv/app/later.html"] = "stamp-2"
        model.apply(.session(ref, .toolComplete(
            toolId: "tc1", name: "write_file", output: "ok", summary: nil,
            inlineDiff: nil, durationS: 0.01, todos: nil
        )))
        await eventually("reloaded on toolComplete") {
            (model.rail.previews[ref]?.selected?.reloadToken ?? 0) > reloadBeforeTool
        }
    }

    func testHideModalCoverAndSecondWindowSuspendIdleServerAndRestartPoller() async throws {
        try await connect()
        fake.putInProject(["s1", "s2"], folders: ["/srv/app"])
        fake.textFiles["/srv/app/index.html"] = "<h1>v1</h1>"; fake.statStamps["/srv/app/index.html"] = "v1"
        fake.textFiles["/srv/app/other.html"] = "<h1>o</h1>"; fake.statStamps["/srv/app/other.html"] = "o1"
        let (tab1, ref1) = await openChat("s1")
        await model.refreshProjectTree(ProfileScope(gatewayId: "g1", profile: "default"))

        model.showWorkspacePane(.preview)
        model.showingChats([tab1], onScreen: nil, workspaceOnScreen: tab1, window: "w1")
        model.openPreview(ref1, source: "/srv/app/index.html", reveal: false, provenance: .file)
        await eventually("baseline loaded") { model.rail.previews[ref1]?.selected?.page?.value != nil }
        let tab = try XCTUnwrap(model.rail.previews[ref1]?.selected)
        let token = try XCTUnwrap(tab.fileToken), root = try XCTUnwrap(tab.fileRoot)
        func makeServer() -> PreviewFileServer {
            let s = PreviewFileServer(
                token: token, root: root, entryPath: "/srv/app/index.html",
                bindingProvider: { [weak model] in model?.previewFileBinding(token: token) },
                reader: { _, path in FsImage(path: path, mimeType: "text/html", data: Data("ok".utf8)) }
            )
            model.registerPreviewServer(s); return s
        }
        func fetch(_ server: PreviewFileServer, _ key: String) async -> Int? {
            var code: Int?
            server.start(taskKey: key, url: "angelos-preview://\(token)/index.html", method: "GET") { code = $0.statusCode }
            await eventually("fetch \(key)") { code != nil }
            return code
        }

        // 1. Tab switch to Settings suspends (503, not closed); returning restores 200 without reloadToken bump
        let server = makeServer()
        let c1 = await fetch(server, "ok1"); XCTAssertEqual(c1, 200)
        let reload0 = tab.reloadToken
        model.showingChats([tab1], onScreen: nil, workspaceOnScreen: nil, window: "w1")
        XCTAssertFalse(server.isClosed)
        let cHidden = await fetch(server, "hidden"); XCTAssertEqual(cHidden, 503)
        model.showingChats([tab1], onScreen: nil, workspaceOnScreen: tab1, window: "w1")
        XCTAssertEqual(model.rail.previews[ref1]?.selected?.reloadToken, reload0)
        let c2 = await fetch(server, "ok2"); XCTAssertEqual(c2, 200)

        // 2. Bot Screen cover suspends; dismissing keeps server alive and restarts stat poller
        model.openScreenCover(BotScreenKey(gatewayId: "g1", profile: "default"), window: "w1")
        let cover = try XCTUnwrap(model.presentedScreenCover(inWindow: "w1"))
        model.screenCoverDidAppear(cover, window: "w1")
        XCTAssertNil(model.previewFileBinding(token: token)); XCTAssertFalse(server.isClosed)
        try? await Task.sleep(for: .milliseconds(50))
        model.beginScreenCoverDismissal(window: "w1"); model.screenCoverDidDismiss(window: "w1")
        let c3 = await fetch(server, "ok3"); XCTAssertEqual(c3, 200)
        fake.statStamps["/srv/app/index.html"] = "v2"
        await eventually("poller restarted after cover") { (model.rail.previews[ref1]?.selected?.reloadToken ?? 0) > reload0 }

        // 3. Second iPad window showing another Preview suspends w1 without closing; windowActivated restores it
        let server2 = makeServer()
        let (tab2, ref2) = await openChat("s2")
        model.showingChats([tab2], onScreen: nil, workspaceOnScreen: tab2, window: "w2")
        model.openPreview(ref2, source: "/srv/app/other.html", reveal: false, provenance: .file)
        XCTAssertNil(model.previewFileBinding(token: token)); XCTAssertFalse(server2.isClosed)
        model.windowActivated("w1")
        let c4 = await fetch(server2, "w1-back"); XCTAssertEqual(c4, 200)

        // 4. Secure-input modal suspends w1; settling + modalDidDismiss restores binding and stat poller
        model.showingChats([tab2], onScreen: tab2, workspaceOnScreen: nil, window: "w2")
        model.windowActivated("w1")
        let reloadBeforeSudo = model.rail.previews[ref1]?.selected?.reloadToken ?? 0
        model.apply(.session(ref2, .sudoRequested(prompt: SudoPrompt(requestId: "su-ib1", command: "sudo id", replayed: false))))
        if let modal = model.activeModal(window: "w2") { model.modalDidAppear(modal, window: "w2") }
        XCTAssertNil(model.previewFileBinding(token: token)); XCTAssertFalse(server2.isClosed)
        try? await Task.sleep(for: .milliseconds(50))
        model.apply(.session(ref2, .promptSettled(promptId: "su-ib1")))
        model.modalDidDismiss(window: "w2")
        XCTAssertNotNil(model.previewFileBinding(token: token))
        fake.statStamps["/srv/app/index.html"] = "v3"
        await eventually("poller restarted after secure input") { (model.rail.previews[ref1]?.selected?.reloadToken ?? 0) > reloadBeforeSudo }
    }

    func testSuspendMidLoadReloadsWebViewAndClearsAbandonedSource() async throws {
        try await connect()
        fake.putInProject(["s1"], folders: ["/srv/app"])
        fake.textFiles["/srv/app/index.html"] = "<h1>v1</h1>"; fake.statStamps["/srv/app/index.html"] = "v1"
        let (tabId, ref) = await openChat("s1")
        await model.refreshProjectTree(ProfileScope(gatewayId: "g1", profile: "default"))

        model.showWorkspacePane(.preview)
        model.showingChats([tabId], onScreen: nil, workspaceOnScreen: tabId, window: "w1")
        model.openPreview(ref, source: "/srv/app/index.html", reveal: false, provenance: .file)
        await eventually("baseline loaded") { model.rail.previews[ref]?.selected?.page?.value != nil }
        let tab = try XCTUnwrap(model.rail.previews[ref]?.selected)
        let token = try XCTUnwrap(tab.fileToken), root = try XCTUnwrap(tab.fileRoot)

        // WebView mid-load: suspending while a read is in flight closes server, bumps reloadToken, and recovers on return
        final class OneGate: @unchecked Sendable {
            private let lock = NSLock()
            private var cont: CheckedContinuation<FsImage, Error>?, _started = false
            var started: Bool { lock.withLock { _started } }
            func wait(_ path: String) async throws -> FsImage {
                try await withCheckedThrowingContinuation { c in lock.withLock { _started = true; cont = c } }
            }
            func finish() {
                let c = lock.withLock { defer { cont = nil }; return cont }
                c?.resume(returning: FsImage(path: "/srv/app/index.html", mimeType: "text/html", data: Data("ok".utf8)))
            }
        }
        let gate = OneGate()
        let server = PreviewFileServer(
            token: token, root: root, entryPath: "/srv/app/index.html",
            bindingProvider: { [weak model] in model?.previewFileBinding(token: token) },
            reader: { _, path in try await gate.wait(path) }
        )
        model.registerPreviewServer(server)
        var gotReply = false
        server.start(taskKey: "in-flight", url: "angelos-preview://\(token)/index.html", method: "GET") { _ in gotReply = true }
        await eventually("read started") { gate.started }

        let reloadBefore = tab.reloadToken
        model.setAppActive(false)
        XCTAssertTrue(server.isClosed, "mid-load suspend must close server so returning recreates WKWebView")
        XCTAssertEqual(model.rail.previews[ref]?.selected?.reloadToken, reloadBefore + 1)
        XCTAssertEqual(model.rail.previews[ref]?.selected?.page?.isLoading, true)
        gate.finish()
        await eventually("permit drained") { server.inFlightPermits == 0 }
        XCTAssertFalse(gotReply)

        model.setAppActive(true)
        XCTAssertNotNil(model.rail.previews[ref]?.selected?.page?.value)
        XCTAssertEqual(model.previewFileBinding(token: token)?.reloadToken, reloadBefore + 1)

        // Source mid-load: suspending removes abandoned .loading entry so returning re-runs Source read
        model.setPreviewMode(ref, id: tab.id, mode: .source)
        XCTAssertEqual(model.rail.previews[ref]?.files[tab.id]?.content.isLoading, true)
        model.setAppActive(false)
        XCTAssertNil(model.rail.previews[ref]?.files[tab.id], "abandoned .loading Source entry must be cleared")
        model.setAppActive(true)
        await eventually("source re-read on return") {
            if case .loaded(.text(let text, _))? = model.rail.previews[ref]?.files[tab.id]?.content { return text.text == "<h1>v1</h1>" }
            return false
        }
    }

    // MARK: - Artifact links (core `preview_link_access`, hermes-p2p `forward.mjs` defaults)

    func testAP2pChatFlagsArtifactLinksOutsideTheDefaultForwardedPorts() async throws {
        var p2pGw = gateway("p2p1", endpoint: "", mode: "p2p")
        p2pGw.authToken = nil
        p2pGw.p2pServerKey = String(repeating: "11", count: 32)
        p2pGw.p2pDeviceKeyId = "dev1"
        p2pGw.p2pDevicePublicKey = String(repeating: "22", count: 32)
        try manager.addGateway(config: p2pGw)
        model.reloadGateways()
        let ref = SessionRef(gatewayId: "p2p1", sessionId: "s1")
        func link(_ url: String) -> Artifact { Artifact(kind: .link, value: url, label: url, timestamp: 1) }

        XCTAssertEqual(model.artifactLinkAccess(ref, link("http://127.0.0.1:3000/")), .openable)
        XCTAssertEqual(model.artifactLinkAccess(ref, link("http://localhost:5173")), .openable, "Vite's 5173 is a default")
        XCTAssertEqual(model.artifactLinkAccess(ref, link("http://localhost:9000/")), .p2pNotForwardedByDefault(port: 9000))
        XCTAssertEqual(model.artifactLinkAccess(ref, link("http://127.0.0.1:8642")), .p2pNotForwardedByDefault(port: 8642))
        XCTAssertEqual(model.artifactLinkAccess(ref, link("https://example.com/docs")), .notLoopbackWeb)
        XCTAssertNil(model.artifactLinkAccess(ref, Artifact(kind: .file, value: "/srv/a.html", label: "a.html", timestamp: 1)))

        XCTAssertEqual(HermesAppModel.artifactCaption(.p2pNotForwardedByDefault(port: 9000)), "Not a default P2P port")
        XCTAssertNil(HermesAppModel.artifactCaption(.openable))
        XCTAssertNil(HermesAppModel.artifactCaption(.gatewayReserved))
        XCTAssertNil(HermesAppModel.artifactCaption(nil))
    }

    func testAGatewaysOwnPortIsNeverOfferedForPreviewFromArtifacts() async throws {
        // A gateway reached on this device's loopback reserves that port for itself.
        try await connect("g1", endpoint: "ws://127.0.0.1:18642/api/ws")
        let (_, ref) = await openChat("s1")
        let own = Artifact(kind: .link, value: "http://127.0.0.1:18642/api/status", label: "status", timestamp: 1)
        let dev = Artifact(kind: .link, value: "http://localhost:9000", label: "localhost:9000", timestamp: 1)
        XCTAssertEqual(model.artifactLinkAccess(ref, own), .gatewayReserved)
        XCTAssertEqual(model.artifactLinkAccess(ref, dev), .openable, "only a P2P chat is flagged")

        await model.openArtifact(SessionTarget(ref: ref, profile: "default", title: "s1"), own)
        XCTAssertNil(model.rail.previews[ref]?.selected, "no Preview tab for the gateway's own port")
        XCTAssertEqual(model.lastNotice, HermesAppModel.reservedGatewayPortReason)
    }

    // MARK: - P2P Dev-Server Preview Forwarding (D5, D6, D7-B)

    func testP2pDevServerPreviewForwardsSharesHandlesErrorsAndReacquiresAfterRealSuspend() async throws {
        var p2pGw = GatewayConfig(
            id: "p2p1", name: "P2P", endpoint: "", authToken: nil, operatorName: "Ana", isActive: true,
            mode: "p2p", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token"
        )
        p2pGw.p2pServerKey = String(repeating: "11", count: 32)
        p2pGw.p2pDeviceKeyId = "dev1"
        p2pGw.p2pDevicePublicKey = String(repeating: "22", count: 32)
        try manager.addGateway(config: p2pGw)
        model.reloadGateways()
        fake.gatewayStatuses["p2p1"] = .connected
        model.apply(.connection(gatewayId: "p2p1", status: .connected))

        let ref = SessionRef(gatewayId: "p2p1", sessionId: "s1")
        model.openSession(gatewayId: "p2p1", sessionId: "s1", profile: "default", title: "S1")
        await eventually("history loaded") { model.sessions[ref]?.historyLoaded == true }
        let tabId = try XCTUnwrap(model.tabs.first(where: { $0.ref == ref })?.id)
        model.showWorkspacePane(.preview)
        model.showingChats([tabId], onScreen: nil, workspaceOnScreen: tabId, window: "w1")

        // 1. https://localhost on P2P gives the explicit unsupported message without mangling scheme.
        model.openPreview(ref, source: "https://localhost:5173/app", reveal: false)
        let httpsTab = try XCTUnwrap(model.rail.previews[ref]?.selected)
        guard case .unsupported(let targetUrl, let reason) = httpsTab.target else {
            return XCTFail("https://localhost on P2P must resolve to Unsupported")
        }
        XCTAssertEqual(targetUrl, "https://localhost:5173/app")
        XCTAssertTrue(reason.contains("HTTPS dev servers aren't supported over P2P yet"))
        model.closePreviewTab(ref, id: httpsTab.id)

        // 2. Legacy rc.5 "too old" error shows cleanly in tab without redundant port prefix.
        let tooOld = "This gateway's P2P server is too old for dev-server preview; upgrade hermes-p2p"
        fake.fail["forwardPreview"] = .Unavailable(message: tooOld)
        model.openPreview(ref, source: "http://localhost:5173/app", reveal: false)
        await eventually("too old error") { model.rail.previews[ref]?.selected?.page?.error != nil }
        XCTAssertEqual(model.rail.previews[ref]?.selected?.page?.error, tooOld)
        if let failedId = model.rail.previews[ref]?.selected?.id { model.closePreviewTab(ref, id: failedId) }
        fake.fail["forwardPreview"] = nil

        // 3. localhost & [::1] on same port share one lease and release only when last tab closes.
        let callsAfterErr = fake.calls("forwardPreview").count
        model.openPreview(ref, source: "http://localhost:5173/app?x=1", reveal: false)
        await eventually("forwarded tab 1") { model.rail.previews[ref]?.selected?.page?.value != nil }
        let tab1 = try XCTUnwrap(model.rail.previews[ref]?.selected)
        XCTAssertEqual(tab1.page?.value, "http://127.0.0.1:40173/app?x=1")
        XCTAssertEqual(tab1.origin, "http://127.0.0.1:40173")
        // onPreviewPageFinished maps the ephemeral local origin back to the logical origin.
        model.onPreviewPageFinished(ref, id: tab1.id, loadedUrl: "http://127.0.0.1:40173/settings?tab=2")
        XCTAssertEqual(model.rail.previews[ref]?.selected?.displayAddress, "http://localhost:5173/settings?tab=2")

        model.openPreview(ref, source: "[::1]:5173/other", reveal: false)
        await eventually("forwarded tab 2") { model.rail.previews[ref]?.selected?.page?.value == "http://127.0.0.1:40173/other" }
        let tab2 = try XCTUnwrap(model.rail.previews[ref]?.selected)
        XCTAssertEqual(fake.calls("forwardPreview").count, callsAfterErr + 1, "second tab on same port must share existing lease")

        model.closePreviewTab(ref, id: tab1.id)
        try? await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(fake.calls("releasePreview"), [], "lease must remain open while second tab uses port")

        model.closePreviewTab(ref, id: tab2.id)
        await eventually("released") { self.fake.calls("releasePreview") == ["releasePreview p2p1 5173"] }

        // 4. Within background grace keeps lease; real suspension (`suspendP2pInBackground`) drops it and foreground re-acquires.
        model.openPreview(ref, source: "127.0.0.1:3000/live", reveal: false)
        await eventually("forwarded 3000") { model.rail.previews[ref]?.selected?.page?.value != nil }
        let beforeUrl = model.rail.previews[ref]?.selected?.page?.value
        let callsBefore = fake.calls("forwardPreview").count

        model.setAppActive(false)
        model.setAppActive(true)
        XCTAssertEqual(fake.calls("forwardPreview").count, callsBefore, "within grace keeps existing lease")
        XCTAssertEqual(model.rail.previews[ref]?.selected?.page?.value, beforeUrl)

        model.setAppActive(false)
        await model.suspendP2pInBackground()?.value
        XCTAssertEqual(model.rail.previews[ref]?.selected?.page?.isLoading, true, "real suspend must reset P2P forward to loading")
        // Reconnecting during resume must preserve .loading (never leave tab stuck on .failed).
        fake.gatewayStatuses["p2p1"] = .reconnecting(attempt: 1, delayMs: 1000, message: "lost")
        model.apply(.connection(gatewayId: "p2p1", status: .reconnecting(attempt: 1, delayMs: 1000, message: "lost")))
        XCTAssertEqual(model.rail.previews[ref]?.selected?.page?.isLoading, true)
        XCTAssertNil(model.rail.previews[ref]?.selected?.page?.error)
        model.setAppActive(true)
        await model.enqueueAppForeground(keptAliveWithinGrace: false).value
        fake.gatewayStatuses["p2p1"] = .connected
        model.apply(.connection(gatewayId: "p2p1", status: .connected))
        await eventually("re-acquired after real suspend + reconnect") {
            self.fake.calls("forwardPreview").count == callsBefore + 1
                && self.model.rail.previews[ref]?.selected?.page?.value != nil
                && self.model.rail.previews[ref]?.selected?.page?.value != beforeUrl
        }

        // 5. Closing tab while forwardPreview is awaiting drops & releases the late lease cleanly.
        final class ForwardGate: @unchecked Sendable {
            private let lock = NSLock()
            private var cont: CheckedContinuation<Void, Never>?
            private var _entered = false
            var entered: Bool { lock.withLock { _entered } }
            func wait() async {
                await withCheckedContinuation { c in
                    lock.withLock { _entered = true; cont = c }
                }
            }
            func open() {
                let c = lock.withLock { defer { cont = nil }; return cont }
                c?.resume()
            }
        }
        let gate = ForwardGate()
        fake.forwardPreviewGate = { await gate.wait() }
        let releasesBefore = fake.calls("releasePreview").count
        model.openPreview(ref, source: "http://localhost:4321/", reveal: false)
        await eventually("forwardPreview entered") { gate.entered }
        if let pendingId = model.rail.previews[ref]?.selected?.id {
            model.closePreviewTab(ref, id: pendingId)
        }
        gate.open()
        fake.forwardPreviewGate = nil
        await eventually("late lease released") {
            self.fake.calls("releasePreview").count > releasesBefore
        }
    }
}
