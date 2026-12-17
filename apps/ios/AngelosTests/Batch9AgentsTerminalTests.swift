import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Batch 9 Slice 1: nested subagent delegation tree (`subagent.roster` + `DelegationCluster`) and
/// bounded agent terminal output stream (`agent.terminal.output` / `terminal.close`).
@MainActor
final class Batch9AgentsTerminalTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch9-slice1-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func gateway(_ id: String = "g1") -> GatewayConfig {
        GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        )
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what)")
    }

    private func connectedGateway(_ id: String = "g1") async throws {
        try model.addGateway(gateway(id))
        await eventually("\(id) connected") { model.isConnected(id) }
    }

    private func openSession(_ id: String, on gatewayId: String = "g1") async -> SessionRef {
        let ref = SessionRef(gatewayId: gatewayId, sessionId: id)
        model.openSession(gatewayId: gatewayId, sessionId: id, profile: "default", title: id.uppercased())
        await eventually("\(id) loaded") { model.sessions[ref]?.historyLoaded == true }
        return ref
    }

    func testDelegationTreeGroupsRootsAndIndentsChildrenWithoutDroppingCycles() async throws {
        try await connectedGateway("g1")
        let ref = await openSession("s1")

        func ev(_ id: String, parent: String? = nil, delegation: String? = nil, depth: UInt32? = nil, status: String = "running") -> SubagentUpdate {
            SubagentUpdate(
                subagentId: id, parentId: parent, delegationId: delegation, childSessionId: nil,
                goal: "goal \(id)", taskIndex: 0, taskCount: delegation == nil ? 1 : 2, depth: depth,
                model: nil, status: status, toolName: nil, toolPreview: nil, text: nil,
                summary: nil, toolCount: nil, durationSeconds: nil, filesWritten: []
            )
        }

        // Batch root r1 + child c1 + grandchild g1, parallel root r2 in same delegation batch, plus standalone solo.
        model.apply(.session(ref, .subagent(eventType: "subagent.start", update: ev("r1", delegation: "del-1", depth: 0))))
        model.apply(.session(ref, .subagent(eventType: "subagent.start", update: ev("c1", parent: "r1", delegation: "del-1", depth: 1))))
        model.apply(.session(ref, .subagent(eventType: "subagent.start", update: ev("gc1", parent: "c1", delegation: "del-1", depth: 2))))
        model.apply(.session(ref, .subagent(eventType: "subagent.complete", update: ev("r2", delegation: "del-1", depth: 0, status: "completed"))))
        model.apply(.session(ref, .subagent(eventType: "subagent.start", update: ev("solo"))))

        let rows = try XCTUnwrap(model.rail.activity[ref]?.subagents)
        let clusters = DelegationCluster.group(rows)
        XCTAssertEqual(clusters.count, 2)
        XCTAssertTrue(clusters[0].isBatch)
        XCTAssertEqual(clusters[0].delegationId, "del-1")
        XCTAssertEqual(clusters[0].nodes.map { "\($0.row.id):\($0.level)" }, ["r1:0", "c1:1", "gc1:2", "r2:0"])
        XCTAssertEqual(clusters[0].activeCount, 3)
        XCTAssertEqual(clusters[0].completedCount, 1)

        XCTAssertFalse(clusters[1].isBatch)
        XCTAssertEqual(clusters[1].nodes.map { "\($0.row.id):\($0.level)" }, ["solo:0"])

        // Cycle safety: mutual parentId cycle still emits both nodes.
        let cycleRows = [
            SubagentRow(id: "x", parentId: "y", goal: "x", status: "running", model: nil),
            SubagentRow(id: "y", parentId: "x", goal: "y", status: "running", model: nil),
        ]
        let cycleClusters = DelegationCluster.group(cycleRows)
        XCTAssertEqual(Set(cycleClusters.flatMap { $0.nodes.map(\.row.id) }), ["x", "y"])
    }

    func testAgentTerminalBufferHandlesLiveChunksSeedResetEvictionAndClose() async throws {
        var buf = AgentTerminalStreamBuffer()

        // Polled snapshot merges growing tails across polls without live chunks, preserves live
        // suffixes without duplicating, and resets when a rolling tail slides past the prior snapshot.
        buf.seed(processId: "p-poll", command: "pytest", outputTail: "step 1\n", running: true)
        XCTAssertEqual(buf.snapshot(for: "p-poll")?.content, "$ pytest\r\nstep 1\n")

        buf.seed(processId: "p-poll", command: "pytest", outputTail: "step 1\nstep 2\n", running: true)
        XCTAssertEqual(buf.snapshot(for: "p-poll")?.content, "$ pytest\r\nstep 1\nstep 2\n")

        // Duplicate poll is a no-op; live tail matching poll suffix avoids double-appending.
        buf.seed(processId: "p-poll", command: "pytest", outputTail: "step 1\nstep 2\n", running: true)
        buf.append(processId: "p-poll", chunk: "step 3\n")
        buf.seed(processId: "p-poll", command: "pytest", outputTail: "step 1\nstep 2\nstep 3\n", running: true)
        XCTAssertEqual(buf.snapshot(for: "p-poll")?.content, "$ pytest\r\nstep 1\nstep 2\nstep 3\n")

        // Rolling tail that slid past `previous` resets cleanly to `$ cmd` + new tail.
        buf.seed(processId: "p-poll", command: "pytest", outputTail: "step 4\nstep 5\n", running: false)
        XCTAssertEqual(buf.snapshot(for: "p-poll")?.content, "$ pytest\r\nstep 4\nstep 5\n")
        XCTAssertTrue(buf.isClosed("p-poll"))

        // Live-first stream is not clobbered when a poll matches its trailing output.
        buf.append(processId: "p-live", chunk: "prefix-line\r\ndelta-1\r\n")
        buf.seed(processId: "p-live", command: "echo hi", outputTail: "delta-1\r\n", running: true)
        XCTAssertEqual(buf.snapshot(for: "p-live")?.content, "prefix-line\r\ndelta-1\r\n")

        buf.seed(processId: "p-cold", command: "ls -la", outputTail: "total 4", running: false)
        XCTAssertEqual(buf.snapshot(for: "p-cold")?.content, "$ ls -la\r\ntotal 4")
        XCTAssertTrue(buf.isClosed("p-cold"))

        // ESC c resets buffer to the suffix after the final reset marker.
        buf.append(processId: "p-live", chunk: "old\u{1B}cnew-1\u{1B}cclean-screen")
        XCTAssertEqual(buf.snapshot(for: "p-live")?.content, "clean-screen")

        // Per-process 256k char cap keeps the tail.
        let huge = String(repeating: "a", count: AgentTerminalStreamBuffer.maxProcessChars + 50) + "TAIL"
        buf.append(processId: "p-cap", chunk: huge)
        let capped = try XCTUnwrap(buf.snapshot(for: "p-cap")?.content)
        XCTAssertEqual(capped.count, AgentTerminalStreamBuffer.maxProcessChars)
        XCTAssertTrue(capped.hasSuffix("TAIL"))

        // Total process count (24) and total char budget (2M) evict oldest streams while keeping newest.
        for i in 0..<28 {
            buf.append(processId: "bulk-\(i)", chunk: String(repeating: "x", count: 100_000))
        }
        XCTAssertLessThanOrEqual(buf.streams.count, AgentTerminalStreamBuffer.maxProcesses)
        XCTAssertLessThanOrEqual(buf.totalChars, AgentTerminalStreamBuffer.maxTotalChars)
        XCTAssertNil(buf.snapshot(for: "bulk-0"), "oldest stream was evicted")
        XCTAssertNotNil(buf.snapshot(for: "bulk-27"), "newest stream survived")

        // Integration through HermesAppModel: polled tail grows across two `refreshProcesses` calls
        // without any live chunk, then a live chunk appends on top cleanly.
        try await connectedGateway("g1")
        let ref = await openSession("s1")
        fake.processes["s1"] = [GatewayProcess(
            processId: "p1", command: "npm run p1", status: "running", exitCode: nil,
            startedEpoch: 1_700_000_000, exitedAt: nil, completionReason: nil, outputTail: "line 1\n"
        )]
        await model.refreshProcesses(model.target(ref, profile: "default", title: nil))
        XCTAssertEqual(model.rail.activity[ref]?.terminalStreams.snapshot(for: "p1")?.content, "$ npm run p1\r\nline 1\n")

        fake.processes["s1"] = [GatewayProcess(
            processId: "p1", command: "npm run p1", status: "running", exitCode: nil,
            startedEpoch: 1_700_000_000, exitedAt: nil, completionReason: nil, outputTail: "line 1\nline 1b\n"
        )]
        await model.refreshProcesses(model.target(ref, profile: "default", title: nil))
        XCTAssertEqual(model.rail.activity[ref]?.terminalStreams.snapshot(for: "p1")?.content, "$ npm run p1\r\nline 1\nline 1b\n")

        model.apply(.session(ref, .agentTerminalOutput(processId: "p1", chunk: "line 2\n")))
        XCTAssertEqual(
            model.rail.activity[ref]?.terminalStreams.displayText(for: "p1", fallbackTail: ""),
            "$ npm run p1\r\nline 1\nline 1b\nline 2\n"
        )
        model.apply(.gateway(gatewayId: "g1", type: "terminal.close", payloadJson: #"{"process_id":"p1"}"#))
        XCTAssertTrue(model.rail.activity[ref]?.terminalStreams.isClosed("p1") ?? false)
    }

    func testAgentTerminalBufferMergeGapFillAndRepeatedTails() async {
        // Case 1: poll `A\n`, live `B\n`, lost `C\n`, poll `A\nB\nC\n` appends only `C\n` (no duplicate `B\n`).
        var gapBuf = AgentTerminalStreamBuffer()
        gapBuf.seed(processId: "p-gap", command: "c", outputTail: "A\n", running: true)
        gapBuf.append(processId: "p-gap", chunk: "B\n")
        gapBuf.seed(processId: "p-gap", command: "c", outputTail: "A\nB\nC\n", running: true)
        XCTAssertEqual(gapBuf.snapshot(for: "p-gap")?.content, "$ c\r\nA\nB\nC\n")

        // Case 2: repeated `tick\n` tails without live chunks grow cleanly across polls.
        var repBuf = AgentTerminalStreamBuffer()
        repBuf.seed(processId: "p-rep", command: "c", outputTail: "tick\n", running: true)
        repBuf.seed(processId: "p-rep", command: "c", outputTail: "tick\ntick\n", running: true)
        repBuf.seed(processId: "p-rep", command: "c", outputTail: "tick\ntick\ntick\n", running: true)
        XCTAssertEqual(repBuf.snapshot(for: "p-rep")?.content, "$ c\r\ntick\ntick\ntick\n")
    }

    func testGlobalAgentRosterRefreshesOpensSessionAndMapsOldGatewayError() async throws {
        fake.sidebarRows["g1"] = [
            ProfileSessions(profile: FakeGatewayClient.profile("work"), sessions: [
                FakeGatewayClient.summary("s-work", title: "Worker Run"),
            ], error: nil),
        ]
        try await connectedGateway("g1")
        await eventually("sidebar loaded") { model.sidebar["g1"]?.isEmpty == false }
        fake.globalAgentRoster["g1"] = [
            SubagentRosterSession(sessionId: "s-work", subagents: 2, background: 1),
        ]

        await model.refreshGlobalAgentRoster(gatewayId: "g1", profile: "work")
        XCTAssertEqual(fake.calls("subagentGlobalRoster"), ["subagentGlobalRoster g1 work"])
        XCTAssertEqual(model.rail.globalAgents["g1"]?.value, [SubagentRosterSession(sessionId: "s-work", subagents: 2, background: 1)])

        model.openGlobalRosterSession(gatewayId: "g1", sessionId: "s-work", fallbackProfile: "default")
        XCTAssertEqual(model.tabs.last?.profile, "work")
        XCTAssertEqual(model.tabs.last?.sessionId, "s-work")

        fake.fail["subagentGlobalRoster"] = .Unavailable(message: "This gateway is too old to list the global agent roster.")
        await model.refreshGlobalAgentRoster(gatewayId: "g1")
        XCTAssertEqual(model.rail.globalAgents["g1"]?.error, "This gateway is too old to list the global agent roster.")
    }
}
