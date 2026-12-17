import Foundation
import XCTest
@testable import Angelos

/// The first-run permission onboarding (PLAN item 11): which steps show, in order, skip, resume,
/// what is saved, and the local network step when the first P2P gateway is added.
final class PermissionOnboardingTests: XCTestCase {
    private func statuses(
        localNetwork: PermissionStatus = .notDetermined,
        notifications: PermissionStatus = .notDetermined,
        camera: PermissionStatus = .notDetermined
    ) -> [PermissionStep: PermissionStatus] {
        [.localNetwork: localNetwork, .notifications: notifications, .camera: camera]
    }

    private func freshDefaults() -> UserDefaults {
        let suite = "permission-onboarding-tests-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        addTeardownBlock { defaults.removePersistentDomain(forName: suite) }
        return defaults
    }

    func testFirstRunAsksLocalNetworkThenNotificationsThenCameraLeavingOutWhatIsSettled() {
        let fresh = PermissionOnboardingRecord()
        XCTAssertEqual(
            PermissionOnboardingRules.firstRunSteps(record: fresh, statuses: statuses(), hasGateways: false),
            [.localNetwork, .notifications, .camera]
        )
        XCTAssertEqual(
            PermissionOnboardingRules.firstRunSteps(
                record: fresh,
                statuses: statuses(notifications: .granted, camera: .notApplicable),
                hasGateways: false
            ),
            [.localNetwork]
        )
        var done = fresh
        done.completed = true
        XCTAssertEqual(PermissionOnboardingRules.firstRunSteps(record: done, statuses: statuses(), hasGateways: false), [])
        // An install that already has gateways is past its first run.
        XCTAssertEqual(PermissionOnboardingRules.firstRunSteps(record: fresh, statuses: statuses(), hasGateways: true), [])
        var resumed = fresh
        resumed.handled = [.localNetwork]
        XCTAssertEqual(
            PermissionOnboardingRules.firstRunSteps(record: resumed, statuses: statuses(), hasGateways: false),
            [.notifications, .camera]
        )
    }

    func testLocalNetworkStatusComesFromTheProbesLastAnswer() {
        var record = PermissionOnboardingRecord()
        XCTAssertEqual(record.localNetworkStatus, .notDetermined)
        record.localNetworkAllowed = true
        XCTAssertEqual(record.localNetworkStatus, .granted)
        record.localNetworkAllowed = false
        XCTAssertEqual(record.localNetworkStatus, .denied)
        XCTAssertTrue(PermissionStatus.notDetermined.canRequest)
        XCTAssertFalse(PermissionStatus.denied.canRequest, "iOS asks once; then only its Settings app can change it")
    }

    func testEachStepCanBeSkippedAndAFinishedOnboardingIsSavedAndNotShownAgain() async {
        let defaults = freshDefaults()
        let onboarding = await PermissionOnboarding(defaults: defaults)
        await onboarding.start(.launch, statuses: statuses(), hasGateways: false)
        let first = await onboarding.session
        XCTAssertEqual(first?.current, .localNetwork)
        XCTAssertEqual(first?.steps.count, 3)

        await onboarding.skip()
        let second = await onboarding.session
        XCTAssertEqual(second?.current, .notifications)
        XCTAssertEqual(PermissionOnboardingRecord.load(from: defaults).handled, [.localNetwork])
        XCTAssertFalse(PermissionOnboardingRecord.load(from: defaults).completed)
        let skippedCounts = await onboarding.wasAskedThisRun(.localNetwork)
        XCTAssertTrue(skippedCounts, "\"Not Now\" is an answer: nothing asks again straight after")

        await onboarding.skip()
        await onboarding.skip()
        let finished = await onboarding.session
        XCTAssertNil(finished)
        XCTAssertTrue(PermissionOnboardingRecord.load(from: defaults).completed)

        let relaunched = await PermissionOnboarding(defaults: defaults)
        await relaunched.start(.launch, statuses: statuses(), hasGateways: false)
        let again = await relaunched.session
        XCTAssertNil(again)
    }

    func testARestartResumesAtTheFirstUnansweredStepAndKeepsTheProbesAnswer() async {
        let defaults = freshDefaults()
        let onboarding = await PermissionOnboarding(defaults: defaults)
        await onboarding.start(.launch, statuses: statuses(), hasGateways: false)
        await onboarding.markAsked(.localNetwork)
        await onboarding.recordLocalNetworkAnswer(true)
        await onboarding.answered(.localNetwork)
        XCTAssertEqual(PermissionOnboardingRecord.load(from: defaults).localNetworkAllowed, true)

        let resumed = await PermissionOnboarding(defaults: defaults)
        let record = await resumed.record
        XCTAssertEqual(record.localNetworkStatus, .granted)
        await resumed.start(.launch, statuses: statuses(localNetwork: record.localNetworkStatus), hasGateways: false)
        let steps = await resumed.session?.steps
        XCTAssertEqual(steps, [.notifications, .camera])
    }

    func testNothingToAskCompletesWithoutShowing() {
        var flow = PermissionOnboardingFlow(record: PermissionOnboardingRecord())
        flow.start(.launch, statuses: statuses(localNetwork: .granted, notifications: .granted, camera: .notApplicable), hasGateways: false)
        XCTAssertNil(flow.session)
        XCTAssertTrue(flow.record.completed)

        var upgraded = PermissionOnboardingFlow(record: PermissionOnboardingRecord())
        upgraded.start(.launch, statuses: statuses(), hasGateways: true)
        XCTAssertNil(upgraded.session)
        XCTAssertTrue(upgraded.record.completed)
    }

    func testAStepSettledElsewhereMovesOnByItself() {
        var flow = PermissionOnboardingFlow(record: PermissionOnboardingRecord())
        flow.start(.launch, statuses: statuses(), hasGateways: false)
        flow.refresh(statuses: statuses(localNetwork: .granted))
        XCTAssertEqual(flow.session?.current, .notifications)
        flow.refresh(statuses: statuses(localNetwork: .granted, notifications: .notDetermined))
        XCTAssertEqual(flow.session?.current, .notifications)
    }

    func testTheFirstP2pGatewayAsksForLocalNetworkOnceWhileItIsMissing() {
        var done = PermissionOnboardingRecord()
        done.completed = true
        var flow = PermissionOnboardingFlow(record: done)
        // The gateways as loaded are the baseline, not an addition.
        flow.observeGateways(hasP2p: false, statuses: statuses())
        XCTAssertNil(flow.session)
        flow.observeGateways(hasP2p: true, statuses: statuses())
        XCTAssertEqual(flow.session, OnboardingSession(trigger: .firstP2pGateway, steps: [.localNetwork]))
        flow.markAsked(.localNetwork)
        flow.answered(.localNetwork)
        XCTAssertNil(flow.session)

        // Removed and added again in the same run: already asked, so not twice in a row.
        flow.observeGateways(hasP2p: false, statuses: statuses(localNetwork: .denied))
        flow.observeGateways(hasP2p: true, statuses: statuses(localNetwork: .denied))
        XCTAssertNil(flow.session)

        // Allowed already: nothing to ask.
        var allowed = PermissionOnboardingFlow(record: done)
        allowed.observeGateways(hasP2p: false, statuses: statuses(localNetwork: .granted))
        allowed.observeGateways(hasP2p: true, statuses: statuses(localNetwork: .granted))
        XCTAssertNil(allowed.session)

        // A first run on screen keeps its own steps.
        var firstRun = PermissionOnboardingFlow(record: PermissionOnboardingRecord())
        firstRun.observeGateways(hasP2p: false, statuses: statuses())
        firstRun.start(.launch, statuses: statuses(), hasGateways: false)
        firstRun.observeGateways(hasP2p: true, statuses: statuses())
        XCTAssertEqual(firstRun.session?.trigger, .launch)
        XCTAssertEqual(firstRun.session?.steps.count, 3)
    }

    func testTheSavedRecordDecodesWhatAnOlderOrDamagedCopyLeftOut() throws {
        let defaults = freshDefaults()
        XCTAssertEqual(PermissionOnboardingRecord.load(from: defaults), PermissionOnboardingRecord())
        defaults.set(Data(#"{"completed":true}"#.utf8), forKey: PermissionOnboardingRecord.defaultsKey)
        var expected = PermissionOnboardingRecord()
        expected.completed = true
        XCTAssertEqual(PermissionOnboardingRecord.load(from: defaults), expected)
        defaults.set(Data("not json".utf8), forKey: PermissionOnboardingRecord.defaultsKey)
        XCTAssertEqual(PermissionOnboardingRecord.load(from: defaults), PermissionOnboardingRecord())
    }
}
