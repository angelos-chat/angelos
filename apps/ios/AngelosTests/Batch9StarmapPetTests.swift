import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Batch 9 Slice 6: Learning Star Map (`HermesAppModel+Starmap`) & Pet Companion (`HermesAppModel+Pet`).
@MainActor
final class Batch9StarmapPetTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch9-slice6-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func gateway(_ id: String = "g1", credentialKind: String = "session_token") -> GatewayConfig {
        GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: credentialKind
        )
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what)")
    }

    private func connectedGateway(_ id: String = "g1", credentialKind: String = "session_token") async throws {
        try model.addGateway(gateway(id, credentialKind: credentialKind))
        await eventually("\(id) connected") { model.isConnected(id) }
    }

    func testStarmapLoadsFiltersRequiresConfirmationForWritesAndRefusesDisconnectDrift() async throws {
        try await connectedGateway("g1")

        model.showStarmap()
        await eventually("starmap graph loaded") {
            if case .loaded = model.starmap.graphLoad { return true }
            return false
        }
        XCTAssertTrue(model.starmap.shown)
        XCTAssertEqual(model.starmap.filteredNodes.count, 3)

        model.starmap.kindFilter = .skill
        XCTAssertEqual(model.starmap.filteredNodes.count, 2)
        model.starmap.searchQuery = "swift"
        XCTAssertEqual(model.starmap.filteredNodes.map(\.id), ["skill:swift-testing"])
        model.starmap.kindFilter = .all
        model.starmap.searchQuery = ""

        model.selectStarmapNode("skill:swift-testing")
        await eventually("node detail loaded") {
            if case .loaded = model.starmap.detailLoad { return true }
            return false
        }
        XCTAssertTrue(model.starmap.draftContent.contains("XCTest"))

        // Edit requires confirmation and passes captured payload even when UI closes confirmation first.
        model.starmap.draftContent = "# swift-testing\nUpdated rule"
        model.requestStarmapSaveEdit()
        guard let editConfirm = model.starmap.confirmation else {
            XCTFail("expected saveEdit confirmation")
            return
        }
        await model.confirmStarmapAction(editConfirm)
        XCTAssertNil(model.starmap.confirmation)
        XCTAssertEqual(fake.starmapStorage.contents["skill:swift-testing"], "# swift-testing\nUpdated rule")

        // Pinned skill cannot be requested for delete locally.
        model.selectStarmapNode("skill:security-rules")
        model.requestStarmapDeleteNode()
        XCTAssertNil(model.starmap.confirmation)
        XCTAssertNotNil(model.starmap.error)

        // Delete non-pinned memory requires confirmation and refuses to fall back across disconnect.
        model.selectStarmapNode("mem:macos-hints")
        await eventually("memory detail loaded") { model.starmap.detailLoad?.value?.id == "mem:macos-hints" }
        model.requestStarmapDeleteNode()
        guard let deleteConfirm = model.starmap.confirmation else {
            XCTFail("expected delete confirmation")
            return
        }

        // Connect second gateway, disconnect g1 before confirming -> write must abort, not land on g2.
        try await connectedGateway("g2")
        model.disconnect(gatewayId: "g1")
        await model.confirmStarmapAction(deleteConfirm)
        XCTAssertTrue(fake.calls("starmapNodeDelete").isEmpty)
        XCTAssertNotNil(model.starmap.error)
    }

    func testPetLifecycleUsesMetaCacheReactsToSessionActivityAndConfirmsRemove() async throws {
        try XCTSkipUnless(HermesAppModel.syncsPetAndLanguagePacks, "The iOS app does not fetch the Pet.")
        try await connectedGateway("g1")

        // didConnect triggers exactly one initial petInfo hydration (no duplicate concurrent refresh).
        await eventually("initial pet loaded") {
            if case .loaded(let info) = model.pet.infoLoad { return info.enabled }
            return false
        }
        XCTAssertEqual(model.pet.activePetInfo?.slug, "hermes-owl")
        XCTAssertEqual(fake.calls("petInfo ").count, 1, "initial hydration must issue exactly one pet.info RPC")

        // Calling refreshActivePet again with matching revision uses pet.info.meta without re-fetching spritesheet.
        let prevInfoCalls = fake.calls("petInfo ").count
        await model.refreshActivePet()
        XCTAssertEqual(fake.calls("petInfo ").count, prevInfoCalls)
        XCTAssertGreaterThan(fake.calls("petInfoMeta").count, 0)

        // Activity-to-row derivation follows agent/pet/state.py priority.
        XCTAssertEqual(
            PetAnimationState.derive(busy: true, awaitingInput: true, toolRunning: true),
            .waiting
        )
        XCTAssertEqual(
            PetAnimationState.derive(busy: true, awaitingInput: true, error: true),
            .failed
        )

        // Gallery + scale + adopt + generate/hatch + confirmed remove.
        await model.loadPetGallery(force: true)
        XCTAssertEqual(model.pet.galleryLoad?.value?.pets.count, 3)

        await model.updatePetScale(2.5)
        XCTAssertEqual(model.pet.scaleValue, 2.5, accuracy: 0.001)

        model.pet.genPrompt = "pixel raven"
        await model.startPetGenerate()
        XCTAssertEqual(model.pet.genDrafts.count, 1)

        model.pet.genHatchName = "Pixel Raven"
        await model.startPetHatch()
        XCTAssertEqual(model.pet.genHatchedPreview?.slug, "hatched-pixel-raven")

        guard let hatchedEntry = model.pet.galleryLoad?.value?.pets.first(where: { $0.slug == "hatched-pixel-raven" }) else {
            XCTFail("hatched pet should appear in gallery")
            return
        }
        model.requestRemovePet(hatchedEntry)
        guard let removeConfirm = model.pet.pendingRemove else {
            XCTFail("expected pet removal confirmation")
            return
        }
        await model.confirmRemovePet(removeConfirm)
        XCTAssertTrue(fake.calls("petRemove").contains(where: { $0.contains("hatched-pixel-raven") }))
    }

    func testPetRefreshCoalescingMarksDirtyAndRunsExactlyOneFollowUpForSelectAndPetChanged() async throws {
        try XCTSkipUnless(HermesAppModel.syncsPetAndLanguagePacks, "The iOS app does not fetch the Pet.")
        final class PetGate: @unchecked Sendable {
            private let lock = NSLock()
            private var continuation: CheckedContinuation<Void, Never>?
            private var hits = 0

            var hitCount: Int { lock.withLock { hits } }
            var isWaiting: Bool { lock.withLock { continuation != nil } }

            func waitOnce() async {
                let shouldWait: Bool = lock.withLock {
                    hits += 1
                    return hits == 1
                }
                guard shouldWait else { return }
                await withCheckedContinuation { c in
                    lock.withLock { continuation = c }
                }
            }

            func release() {
                let c: CheckedContinuation<Void, Never>? = lock.withLock {
                    let current = continuation
                    continuation = nil
                    return current
                }
                c?.resume()
            }
        }

        // 1. Hold initial `petInfo` returning "hermes-owl"; while in flight, adopt "hermes-fox" AND
        // burst two `pet.changed` events. Releasing must run exactly one follow-up `petInfo` RPC
        // (total 2) and settle on "hermes-fox".
        let gate1 = PetGate()
        fake.petInfoGate = { @Sendable in await gate1.waitOnce() }

        try await connectedGateway("g1")
        await eventually("first petInfo held at gate") { gate1.isWaiting }
        XCTAssertEqual(fake.calls("petInfo ").count, 1)

        let selectTask = Task { await model.selectPet("hermes-fox") }
        await eventually("selectPet reached gateway and marked refresh dirty") {
            fake.calls("petSelect").contains("petSelect g1 hermes-fox") && model.petTasks.refreshDirty
        }
        // Burst two concurrent `pet.changed` events while the first pass is still held: must still
        // coalesce into exactly ONE follow-up pass.
        model.apply(.gateway(gatewayId: "g1", type: "pet.changed", payloadJson: #"{"enabled":true,"slug":"hermes-fox"}"#))
        model.apply(.gateway(gatewayId: "g1", type: "pet.changed", payloadJson: #"{"enabled":true,"slug":"hermes-fox"}"#))

        gate1.release()
        await selectTask.value

        XCTAssertEqual(fake.calls("petInfo ").count, 2, "dirty coalescing must run exactly one follow-up pet.info after the in-flight pass")
        XCTAssertEqual(model.pet.activePetInfo?.slug, "hermes-fox", "adopted pet must replace stale in-flight response")
        XCTAssertFalse(model.petTasks.refreshDirty)

        // 2. While another refresh is in flight returning enabled=true, `pet.changed` with
        // enabled=false arrives (and gateway disables the pet): dirty follow-up must reconcile to disabled.
        let gate2 = PetGate()
        fake.petInfoGate = { @Sendable in await gate2.waitOnce() }
        // Force full `pet.info` by bumping server revision without changing local cache yet.
        fake.petStorage.revision = "rev-fox-2"
        let refreshTask = Task { await model.refreshActivePet() }
        await eventually("second scenario petInfo held at gate") { gate2.isWaiting }

        fake.petStorage.enabled = false
        model.apply(.gateway(gatewayId: "g1", type: "pet.changed", payloadJson: #"{"enabled":false}"#))
        await eventually("pet.changed disabled marked refresh dirty") { model.petTasks.refreshDirty }

        gate2.release()
        await refreshTask.value
        await eventually("pet disabled settled after dirty follow-up") { model.pet.activePetInfo == nil }
        XCTAssertEqual(model.pet.infoLoad?.value?.enabled, false)
    }
}
