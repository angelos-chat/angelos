package tech.route.angelos.android.model

import tech.route.angelos.android.core.GatewayConfig
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The first-run permission onboarding (PLAN item 11): which steps show, in order, skip and resume. */
class PermissionOnboardingTest {
    private fun statuses(
        localNetwork: PermissionStatus = PermissionStatus.NotRequested,
        notifications: PermissionStatus = PermissionStatus.NotRequested,
        camera: PermissionStatus = PermissionStatus.NotRequested,
    ) = mapOf(
        PermissionStep.LocalNetwork to localNetwork,
        PermissionStep.Notifications to notifications,
        PermissionStep.Camera to camera,
    )

    private fun gateway(id: String, p2p: Boolean = false) = GatewayConfig(
        id = id, name = id, endpoint = if (p2p) "p2p://$id" else "ws://192.168.1.5:8642/api/ws", authToken = null,
        operatorName = "Ana", isActive = true, mode = if (p2p) "p2p" else "remote", sshHost = null, sshUser = null,
        sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
        runsOnThisMac = false,
    )

    @Test
    fun statusTellsNeverAskedFromDeniedFromBlocked() {
        val rules = PermissionOnboardingRules
        assertEquals(PermissionStatus.NotApplicable, rules.status(applicable = false, granted = false, requested = true, showRationale = false))
        assertEquals(PermissionStatus.Granted, rules.status(applicable = true, granted = true, requested = true, showRationale = false))
        assertEquals(PermissionStatus.NotRequested, rules.status(applicable = true, granted = false, requested = false, showRationale = false))
        assertEquals(PermissionStatus.Denied, rules.status(applicable = true, granted = false, requested = true, showRationale = true))
        // Android's rationale flag is also true after one refusal the app did not record (a lazy prompt).
        assertEquals(PermissionStatus.Denied, rules.status(applicable = true, granted = false, requested = false, showRationale = true))
        assertEquals(PermissionStatus.Blocked, rules.status(applicable = true, granted = false, requested = true, showRationale = false))
        assertTrue(PermissionStatus.NotRequested.canRequest)
        assertTrue(PermissionStatus.Denied.canRequest)
        assertFalse(PermissionStatus.Blocked.canRequest)
        assertFalse(PermissionStatus.Granted.canRequest)
    }

    @Test
    fun firstRunAsksLocalNetworkThenNotificationsThenCameraAndLeavesOutWhatIsGrantedOrAbsent() {
        val rules = PermissionOnboardingRules
        val fresh = PermissionOnboardingRecord()
        assertEquals(
            listOf(PermissionStep.LocalNetwork, PermissionStep.Notifications, PermissionStep.Camera),
            rules.firstRunSteps(fresh, statuses(), hasGateways = false),
        )
        assertEquals(
            listOf(PermissionStep.Notifications),
            rules.firstRunSteps(
                fresh,
                statuses(localNetwork = PermissionStatus.NotApplicable, camera = PermissionStatus.Granted),
                hasGateways = false,
            ),
        )
        // A finished onboarding never shows again; an install that already has gateways is past its first run.
        assertEquals(emptyList<PermissionStep>(), rules.firstRunSteps(fresh.copy(completed = true), statuses(), hasGateways = false))
        assertEquals(emptyList<PermissionStep>(), rules.firstRunSteps(fresh, statuses(), hasGateways = true))
        // Resume: steps already answered or skipped are not shown again.
        assertEquals(
            listOf(PermissionStep.Camera),
            rules.firstRunSteps(
                fresh.copy(handled = setOf(PermissionStep.LocalNetwork, PermissionStep.Notifications)),
                statuses(),
                hasGateways = false,
            ),
        )
    }

    @Test
    fun launchShowsTheStepsAndSkippingEachFinishesAndPersists() {
        val prefs = InMemoryPreferences()
        val onboarding = PermissionOnboarding(prefs)
        onboarding.start(OnboardingTrigger.Launch, statuses(), hasGateways = false)
        assertEquals(PermissionStep.LocalNetwork, onboarding.session.value?.current)
        assertEquals(3, onboarding.session.value?.steps?.size)

        onboarding.skip()
        assertEquals(PermissionStep.Notifications, onboarding.session.value?.current)
        assertEquals(setOf(PermissionStep.LocalNetwork), prefs.permissionOnboarding().handled)
        // "Not now" is an answer too: the in-context prompt does not ask straight after it.
        assertTrue(onboarding.wasAskedThisRun(PermissionStep.LocalNetwork))
        assertFalse(PermissionStep.LocalNetwork in prefs.permissionOnboarding().requested)
        assertFalse(prefs.permissionOnboarding().completed)

        onboarding.skip()
        onboarding.skip()
        assertNull(onboarding.session.value)
        assertTrue(prefs.permissionOnboarding().completed)

        // Shown once: a new process with the same preferences does not start it again.
        val again = PermissionOnboarding(prefs)
        again.start(OnboardingTrigger.Launch, statuses(), hasGateways = false)
        assertNull(again.session.value)
    }

    @Test
    fun aRestartResumesAtTheFirstUnansweredStep() {
        val prefs = InMemoryPreferences()
        PermissionOnboarding(prefs).apply {
            start(OnboardingTrigger.Launch, statuses(), hasGateways = false)
            markRequested(PermissionStep.LocalNetwork)
            answered(PermissionStep.LocalNetwork)
        }
        assertEquals(setOf(PermissionStep.LocalNetwork), prefs.permissionOnboarding().requested)

        val resumed = PermissionOnboarding(prefs)
        resumed.start(OnboardingTrigger.Launch, statuses(localNetwork = PermissionStatus.Granted), hasGateways = false)
        assertEquals(listOf(PermissionStep.Notifications, PermissionStep.Camera), resumed.session.value?.steps)
    }

    @Test
    fun nothingToAskFinishesWithoutShowingAndAnInstallWithGatewaysIsLeftAlone() {
        val prefs = InMemoryPreferences()
        val allSet = statuses(PermissionStatus.NotApplicable, PermissionStatus.Granted, PermissionStatus.NotApplicable)
        PermissionOnboarding(prefs).apply {
            start(OnboardingTrigger.Launch, allSet, hasGateways = false)
            assertNull(session.value)
        }
        assertTrue(prefs.permissionOnboarding().completed)

        val upgraded = InMemoryPreferences()
        PermissionOnboarding(upgraded).apply {
            start(OnboardingTrigger.Launch, statuses(), hasGateways = true)
            assertNull(session.value)
        }
        assertTrue(upgraded.permissionOnboarding().completed)
    }

    @Test
    fun aStepGrantedElsewhereMovesOnByItself() {
        val onboarding = PermissionOnboarding(InMemoryPreferences())
        onboarding.start(OnboardingTrigger.Launch, statuses(), hasGateways = false)
        onboarding.refresh(statuses(localNetwork = PermissionStatus.Granted))
        assertEquals(PermissionStep.Notifications, onboarding.session.value?.current)
        // A status that is still open leaves the step on screen.
        onboarding.refresh(statuses(localNetwork = PermissionStatus.Granted, notifications = PermissionStatus.Denied))
        assertEquals(PermissionStep.Notifications, onboarding.session.value?.current)
    }

    @Test
    fun theFirstP2pGatewayAsksForLocalNetworkOnceWhenItIsStillMissing() {
        val prefs = InMemoryPreferences(permissionOnboarding = PermissionOnboardingRecord(completed = true))
        val onboarding = PermissionOnboarding(prefs)
        val lan = gateway("lan")
        val p2p = gateway("p2p", p2p = true)

        // The registry as loaded is the baseline, not an addition.
        onboarding.observeGateways(listOf(lan), statuses())
        assertNull(onboarding.session.value)
        onboarding.observeGateways(listOf(lan, p2p), statuses())
        assertEquals(listOf(PermissionStep.LocalNetwork), onboarding.session.value?.steps)
        assertEquals(OnboardingTrigger.FirstP2pGateway, onboarding.session.value?.trigger)
        onboarding.markRequested(PermissionStep.LocalNetwork)
        onboarding.answered(PermissionStep.LocalNetwork)
        assertNull(onboarding.session.value)
        assertTrue(prefs.permissionOnboarding().completed)

        // Removing and adding P2P again in the same run: already asked, so not twice in a row.
        onboarding.observeGateways(listOf(lan), statuses())
        onboarding.observeGateways(listOf(lan, p2p), statuses(localNetwork = PermissionStatus.Denied))
        assertNull(onboarding.session.value)
    }

    @Test
    fun theP2pStepIsNotShownWhenLocalNetworkIsGrantedOrNotOnThisAndroid() {
        for (status in listOf(PermissionStatus.Granted, PermissionStatus.NotApplicable)) {
            val onboarding = PermissionOnboarding(InMemoryPreferences(permissionOnboarding = PermissionOnboardingRecord(completed = true)))
            onboarding.observeGateways(emptyList(), statuses(localNetwork = status))
            onboarding.observeGateways(listOf(gateway("p2p", p2p = true)), statuses(localNetwork = status))
            assertNull(onboarding.session.value)
        }
    }

    @Test
    fun theP2pStepWaitsForAFirstRunOnboardingOnScreen() {
        val onboarding = PermissionOnboarding(InMemoryPreferences())
        onboarding.observeGateways(emptyList(), statuses())
        onboarding.start(OnboardingTrigger.Launch, statuses(), hasGateways = false)
        onboarding.observeGateways(listOf(gateway("p2p", p2p = true)), statuses())
        assertEquals(OnboardingTrigger.Launch, onboarding.session.value?.trigger)
        assertEquals(3, onboarding.session.value?.steps?.size)
    }

    @Test
    fun askedThisRunIsKeptSoInContextPromptsDoNotAskAgainAtOnce() {
        val onboarding = PermissionOnboarding(InMemoryPreferences())
        assertFalse(onboarding.wasAskedThisRun(PermissionStep.LocalNetwork))
        onboarding.markRequested(PermissionStep.LocalNetwork)
        assertTrue(onboarding.wasAskedThisRun(PermissionStep.LocalNetwork))
        assertFalse(onboarding.wasAskedThisRun(PermissionStep.Notifications))
        // A new run starts with nothing asked, but remembers what was ever requested.
        val prefs = InMemoryPreferences()
        PermissionOnboarding(prefs).markRequested(PermissionStep.Notifications)
        val next = PermissionOnboarding(prefs)
        assertFalse(next.wasAskedThisRun(PermissionStep.Notifications))
        assertTrue(next.record.value.requested.contains(PermissionStep.Notifications))
    }

    @Test
    fun aFailedConnectWithoutLocalNetworkSaysSoInsteadOfTheGenericError() {
        val failed = ConnectionState.Failed("connection error: Connection timed out")
        assertEquals(
            ConnectionBanner.Failed("connection error: Connection timed out", needsLocalNetwork = true),
            ConnectionDisplay.resolve(failed, isOnline = true, elapsedMs = 0, localNetworkMissing = true),
        )
        assertEquals(
            ConnectionBanner.Failed("connection error: Connection timed out"),
            ConnectionDisplay.resolve(failed, isOnline = true, elapsedMs = 0),
        )
        // Only a failure says so: offline and connecting keep their own display.
        assertEquals(ConnectionBanner.Offline, ConnectionDisplay.resolve(failed, isOnline = false, elapsedMs = 0, localNetworkMissing = true))
        assertEquals(
            ConnectionBanner.Disconnected,
            ConnectionDisplay.resolve(ConnectionState.Disconnected, isOnline = true, elapsedMs = 0, localNetworkMissing = true),
        )
    }
}
