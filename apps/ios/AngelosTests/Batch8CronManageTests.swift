import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
final class Batch8CronManageTests: XCTestCase {
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var suiteName: String!
    private var defaults: UserDefaults!
    private var configDir: URL!

    override func setUp() async throws {
        fake = FakeGatewayClient()
        suiteName = "test.batch8.cronmanage.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)!
        configDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-cronmanage-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: configDir, withIntermediateDirectories: true)
        let manager = try MultiGatewayManager(configDir: configDir.path)
        model = HermesAppModel(manager: manager, client: fake, defaults: defaults)
        try model.addGateway(GatewayConfig(
            id: "g1",
            name: "G1",
            endpoint: "ws://127.0.0.1:8642/api/ws",
            authToken: nil,
            operatorName: "ops",
            isActive: true,
            mode: "remote",
            sshHost: nil,
            sshUser: nil,
            sshPort: nil,
            sshKeyPath: nil,
            sshRemotePort: nil,
            credentialKind: "session_token"
        ))
        await eventually("g1 connected") { model.isConnected("g1") && model.sidebar["g1"] != nil }
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suiteName)
        if let configDir {
            try? FileManager.default.removeItem(at: configDir)
        }
        model = nil
        fake = nil
    }

    func testLoadCronManageSelectsJobAndLoadsTargetsBlueprintsAndRuns() async throws {
        fake.storedCronRuns["cron-1"] = [
            CronRun(id: "run-1", sessionId: nil, title: "09:00 summary", preview: "All green", status: "completed", at: 1_762_940_000)
        ]
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadCronManage(force: true)

        XCTAssertEqual(model.settings.cronManage.allJobs.map(\.id), ["cron-1"])
        XCTAssertEqual(model.settings.cronManage.selectedJob?.title, "Morning Summary")
        XCTAssertEqual(model.settings.cronManage.targets.count, 3)
        XCTAssertEqual(model.settings.cronManage.blueprints.first?.key, "morning-brief")
        XCTAssertEqual(model.settings.cronManage.runsByJob["cron-1"]?.value?.first?.preview, "All green")
    }

    func testCreateUpdateAndBlueprintInstantiateWith422AndLocalDeliverNormalization() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadCronManage(force: true)

        // Create with missing prompt refuses locally before network write.
        let invalidCreated = await model.createCronManageJob(CronJobDraft(prompt: "   ", schedule: "0 10 * * *"))
        XCTAssertFalse(invalidCreated)
        XCTAssertNotNil(model.settings.cronManage.error)

        let created = await model.createCronManageJob(CronJobDraft(
            name: "Security check",
            prompt: "Audit dependencies",
            schedule: "0 11 * * *",
            deliver: "slack",
            model: "gpt-5",
            provider: "openai",
            repeatCount: "5"
        ))
        XCTAssertTrue(created)
        let job = try XCTUnwrap(model.settings.cronManage.selectedJob)
        XCTAssertEqual(job.name, "Security check")
        XCTAssertEqual(job.model, "gpt-5")
        XCTAssertEqual(job.`repeat`, "5")

        // Clear model & repeat via draft edit -> explicit clearModel/clearRepeat sent.
        var editDraft = CronJobDraft.from(job)
        editDraft.model = ""
        editDraft.repeatCount = ""
        editDraft.deliver = ""
        let updated = await model.updateCronManageJob(original: job, draft: editDraft)
        XCTAssertTrue(updated)
        let refreshed = try XCTUnwrap(model.settings.cronManage.selectedJob)
        XCTAssertNil(refreshed.model)
        XCTAssertNil(refreshed.`repeat`)
        XCTAssertEqual(refreshed.deliver, "local")

        // Blueprint 422 surfaces cleaned inline error without "422:" prefix.
        let bpFail = await model.instantiateCronBlueprint(key: "morning-brief", values: [
            CronBlueprintSlotValue(name: "time", value: ""),
            CronBlueprintSlotValue(name: "deliver", value: "origin")
        ])
        XCTAssertFalse(bpFail)
        XCTAssertEqual(model.settings.cronManage.blueprintError, "Field 'time' is required")

        let bp = try XCTUnwrap(model.settings.cronManage.blueprints.first)
        var slots = cronBlueprintInitialValues(fields: bp.fields)
        XCTAssertEqual(slots.first(where: { $0.name == "deliver" })?.value, "local")
        let bpOk = await model.instantiateCronBlueprint(key: bp.key, values: slots)
        XCTAssertTrue(bpOk)
        XCTAssertNil(model.settings.cronManage.blueprintError)
        XCTAssertEqual(model.settings.cronManage.selectedJob?.deliver, "local")
        _ = slots.popLast()
    }

    func testCancelLiveRunHoldsStoppingUntilSettledAndDeleteRequiresConfirmation() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadCronManage(force: true)
        let job = try XCTUnwrap(model.settings.cronManage.allJobs.first)

        fake.setSlice4JobExecution(
            gatewayId: "g1",
            jobId: job.id,
            execution: CronJobExecution(id: "exec-99", status: "running", claimedAt: "2026-11-13T09:00:00Z", error: nil)
        )
        await model.loadCronManage(force: true)
        let liveJob = try XCTUnwrap(model.settings.cronManage.selectedJob)
        XCTAssertTrue(cronJobIsLiveRunning(job: liveJob))

        await model.cancelCronManageRun(job: liveJob)
        // Fake settles execution to `cancelled`, so reload clears stoppingJobIds cleanly.
        XCTAssertFalse(model.settings.cronManage.stoppingJobIds.contains(liveJob.id))
        XCTAssertEqual(model.settings.cronManage.selectedJob?.lastCancelReason, "cancelled on request (Stop)")

        // Request delete -> only pendingDelete set; no deletion until confirmed.
        model.requestDeleteCronManageJob(liveJob)
        let pending = try XCTUnwrap(model.settings.cronManage.pendingDelete)
        XCTAssertEqual(pending.id, liveJob.id)
        XCTAssertEqual(model.settings.cronManage.allJobs.count, 1)
        XCTAssertFalse(fake.calls.contains("cronJobAction g1 \(liveJob.id) delete"))

        // The dialog clears `pendingDelete` as it closes, before the confirm Task runs.
        model.settings.cronManage.pendingDelete = nil
        await model.confirmDeleteCronManageJob(pending)
        XCTAssertEqual(fake.calls("cronJobAction"), ["cronJobAction g1 \(liveJob.id) delete"])
        XCTAssertTrue(model.settings.cronManage.allJobs.isEmpty)
    }

    /// A write never moves to another gateway: with the Settings scope gone it fails instead.
    func testWritesRefuseAGatewayThatIsNoLongerConnected() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadCronManage(force: true)
        let job = try XCTUnwrap(model.settings.cronManage.selectedJob)
        model.requestDeleteCronManageJob(job)

        model.settings.scope = ProfileScope(gatewayId: "gone", profile: "default")
        model.settings.cronManage.pendingDelete = nil
        await model.confirmDeleteCronManageJob(job)
        await model.performCronManageAction(job: job, action: .runNow)
        await model.cancelCronManageRun(job: job)
        let updated = await model.updateCronManageJob(original: job, draft: CronJobDraft.from(job))
        XCTAssertFalse(updated)
        XCTAssertTrue(fake.calls("cronJobAction").isEmpty, "\(fake.calls)")
        XCTAssertTrue(fake.calls("cronJobCancel").isEmpty)
        XCTAssertTrue(fake.calls("cronJobUpdate").isEmpty)
        XCTAssertEqual(model.settings.cronManage.error, "This gateway is no longer connected.")
        XCTAssertEqual(model.settings.scope?.gatewayId, "gone")
    }

    /// An edit sends only what changed, as desktop's `cronEditorUpdates` does: a rename resends no
    /// `script` (whose sandbox check, `web_server_cron.py:40-56`, can refuse it) or schedule.
    func testEditSendsOnlyTheFieldsThatChanged() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadCronManage(force: true)
        var job = try XCTUnwrap(model.settings.cronManage.selectedJob)
        job.script = "digest.py"

        var rename = CronJobDraft.from(job)
        rename.name = "Morning Digest"
        let patch = rename.toUpdatePatch(against: job)
        XCTAssertEqual(patch.name, "Morning Digest")
        XCTAssertNil(patch.prompt)
        XCTAssertNil(patch.schedule)
        XCTAssertNil(patch.deliver)
        XCTAssertNil(patch.script)
        XCTAssertFalse(patch.clearScript)
        XCTAssertNil(patch.model)
        XCTAssertFalse(patch.clearModel)
        XCTAssertNil(patch.timezone)
        XCTAssertNil(patch.catchUp)
        XCTAssertFalse(patch.clearCatchUp)
        XCTAssertNil(patch.noAgent)
        XCTAssertNil(patch.enabled)

        // Emptied overrides are cleared; a changed schedule is sent trimmed.
        var edit = CronJobDraft.from(job)
        edit.timezone = " "
        edit.catchUp = nil
        edit.schedule = " 0 10 * * * "
        let cleared = edit.toUpdatePatch(against: job)
        XCTAssertTrue(cleared.clearTimezone)
        XCTAssertTrue(cleared.clearCatchUp)
        XCTAssertEqual(cleared.schedule, "0 10 * * *")
        XCTAssertNil(cleared.name)
        XCTAssertNil(cleared.script)

        // Through the model, too.
        let saved = await model.updateCronManageJob(original: job, draft: rename)
        XCTAssertTrue(saved)
        XCTAssertEqual(fake.lastCronUpdatePatch?.name, "Morning Digest")
        XCTAssertNil(fake.lastCronUpdatePatch?.script)
        XCTAssertNil(fake.lastCronUpdatePatch?.schedule)
    }

    /// Run Now waits for the run: until it answers the run is live, so Stop shows and the list is
    /// polled quietly (desktop `jobRunLive`, `LIVE_RUN_POLL_MS`). A run stopped meanwhile is not
    /// reported as triggered (`index.tsx:587`).
    func testRunNowIsLiveUntilItAnswersAndAStoppedRunIsNotReportedTriggered() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        await model.loadCronManage(force: true)
        let job = try XCTUnwrap(model.settings.cronManage.selectedJob)
        XCTAssertFalse(model.settings.cronManage.pollsLiveRuns)

        await model.performCronManageAction(job: job, action: .runNow)
        XCTAssertEqual(model.settings.cronManage.notice, "Triggered “Morning Summary”.")
        XCTAssertTrue(model.settings.cronManage.triggeringJobIds.isEmpty)

        fake.cronRunNowDelay = .seconds(1)
        let run = Task { await self.model.performCronManageAction(job: job, action: .runNow) }
        await eventually("Run Now is waiting") { model.settings.cronManage.triggeringJobIds.contains(job.id) }
        XCTAssertTrue(model.settings.cronManage.runIsLive(job), "Stop shows while Run Now waits")
        XCTAssertTrue(model.settings.cronManage.pollsLiveRuns)

        // The run is claimed. The poll keeps the list on screen while it reads.
        fake.setSlice4JobExecution(
            gatewayId: "g1",
            jobId: job.id,
            execution: CronJobExecution(id: "exec-7", status: "running", claimedAt: "2026-11-13T09:00:00Z", error: nil)
        )
        fake.settingsSlice4Delay = .milliseconds(100)
        let poll = Task { await self.model.pollCronManageJobs() }
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertNotNil(model.settings.cronManage.jobs?.value, "no loading state while polling")
        await poll.value
        fake.settingsSlice4Delay = nil
        let live = try XCTUnwrap(model.settings.cronManage.selectedJob)
        XCTAssertEqual(live.liveExecution?.id, "exec-7")

        await model.cancelCronManageRun(job: live)
        XCTAssertTrue(model.settings.cronManage.stoppingJobIds.isEmpty, "the poll after Stop settles it")
        XCTAssertEqual(model.settings.cronManage.notice, "Stop requested for “Morning Summary”.")

        await run.value
        XCTAssertTrue(model.settings.cronManage.triggeringJobIds.isEmpty)
        XCTAssertFalse(model.settings.cronManage.pollsLiveRuns)
        XCTAssertEqual(model.settings.cronManage.notice, "Stop requested for “Morning Summary”.", "not “Triggered”")
    }

    func testStaleCronManageResponseIsDiscardedOnScopeSwitch() async throws {
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "default"))
        fake.settingsSlice4Delay = .milliseconds(120)

        let task = Task { await model.loadCronManage(force: true) }
        try await Task.sleep(for: .milliseconds(25))
        model.selectSettingsScope(ProfileScope(gatewayId: "g1", profile: "work"))
        await task.value

        XCTAssertNil(model.settings.cronManage.jobs)
    }

    private func eventually(_ message: String, timeout: Duration = .seconds(3), _ condition: () -> Bool) async {
        let deadline = ContinuousClock.now + timeout
        while ContinuousClock.now < deadline {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(15))
        }
        XCTFail("Timed out waiting for: \(message)")
    }
}
