package tech.route.angelos.android.ui

import android.Manifest
import android.app.Application
import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.ActivityResultRegistryOwner
import androidx.activity.result.contract.ActivityResultContract
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.core.app.ActivityOptionsCompat
import tech.route.angelos.android.MainActivity
import tech.route.angelos.android.R
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesClient
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.MultiGatewayManager
import tech.route.angelos.android.designsystem.AngelosTheme
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.InMemoryPreferences
import tech.route.angelos.android.model.PermissionOnboardingRecord
import tech.route.angelos.android.model.PermissionStep
import tech.route.angelos.android.platform.AndroidAppPermissions
import tech.route.angelos.android.platform.LOCAL_NETWORK_PERMISSION_NAME
import tech.route.angelos.android.platform.LocalAppPermissions
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * The permission onboarding (PLAN item 11), Settings ▸ Permissions, and a failed
 * connect's "Allow". Robolectric runs API 35, where `ACCESS_LOCAL_NETWORK` does not exist yet, so
 * these tests read it as an Android 17 device would ([AndroidAppPermissions] `localNetworkApplicable`);
 * grants are Robolectric's shadow permissions and the system dialog is a registry that answers.
 */
@RunWith(RobolectricTestRunner::class)
@Config(qualifiers = "w411dp-h891dp")
class PermissionOnboardingUiTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @get:Rule
    val directory = TemporaryFolder()

    private val app: Application get() = compose.activity.application

    private fun text(id: Int) = compose.activity.getString(id)

    /** The system permission dialog: records each ask and answers [grant]; a grant is kept as a shadow permission. */
    private inner class AnsweringRegistry(var grant: Boolean) : ActivityResultRegistry() {
        val asked = mutableListOf<String>()

        override fun <I, O> onLaunch(
            requestCode: Int,
            contract: ActivityResultContract<I, O>,
            input: I,
            options: ActivityOptionsCompat?,
        ) {
            val permission = input as String
            asked += permission
            if (grant) shadowOf(app).grantPermissions(permission)
            dispatchResult(requestCode, grant)
        }
    }

    private fun show(model: AppModel, registry: AnsweringRegistry, content: @Composable () -> Unit) {
        val owner = object : ActivityResultRegistryOwner {
            override val activityResultRegistry: ActivityResultRegistry = registry
        }
        compose.runOnUiThread {
            compose.activity.setContentView(
                ComposeView(compose.activity).apply {
                    setContent {
                        AngelosTheme {
                            CompositionLocalProvider(
                                LocalActivityResultRegistryOwner provides owner,
                                LocalAppPermissions provides AndroidAppPermissions(compose.activity, localNetworkApplicable = true),
                            ) { content() }
                        }
                    }
                },
            )
        }
    }

    private fun withModel(
        gateways: List<GatewayConfig> = emptyList(),
        preferences: InMemoryPreferences = InMemoryPreferences(),
        client: (HermesClientInterface) -> HermesClientInterface = { it },
        block: (AppModel) -> Unit,
    ) {
        MultiGatewayManager(directory.root.absolutePath).use { manager ->
            gateways.forEach(manager::addGateway)
            HermesClient(manager).use { core ->
                val model = AppModel(manager, client(core), preferences = preferences, hostResolver = { emptyArray() })
                try {
                    block(model)
                } finally {
                    compose.runOnUiThread { model.close() }
                }
            }
        }
    }

    private fun waitForStep(step: PermissionStep) {
        compose.waitUntil(5_000) {
            compose.onAllNodesWithTag(onboardingStepTag(step)).fetchSemanticsNodes().isNotEmpty()
        }
        compose.focusWindowOf(compose.onNodeWithTag(ONBOARDING_TAG))
    }

    private fun onboardingGone() =
        compose.onAllNodesWithTag(ONBOARDING_TAG).fetchSemanticsNodes().isEmpty()

    @Test
    fun theAppShowsTheOnboardingOnItsFirstRun() {
        // The app as launched: a fresh install, no gateways, notifications not allowed yet.
        compose.waitUntil(10_000) {
            compose.onAllNodesWithTag(onboardingStepTag(PermissionStep.Notifications)).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithTag(ONBOARDING_TAG).assertIsDisplayed()
        // API 35 has no local network permission: that step is left out.
        assertTrue(compose.onAllNodesWithTag(onboardingStepTag(PermissionStep.LocalNetwork)).fetchSemanticsNodes().isEmpty())
    }

    @Test
    fun eachStepCanBeSkippedAndTheOnboardingDoesNotShowAgain() {
        val preferences = InMemoryPreferences()
        val registry = AnsweringRegistry(grant = true)
        withModel(preferences = preferences) { model ->
            show(model, registry) { PermissionOnboardingHost(model) }
            waitForStep(PermissionStep.LocalNetwork)
            compose.onNodeWithTag(ONBOARDING_STEP_COUNT_TAG).assertIsDisplayed()
            compose.onNodeWithTag(ONBOARDING_SKIP_TAG).performClick()
            waitForStep(PermissionStep.Notifications)
            compose.onNodeWithTag(ONBOARDING_SKIP_TAG).performClick()
            compose.waitUntil(5_000) { onboardingGone() || compose.onAllNodesWithTag(onboardingStepTag(PermissionStep.Camera)).fetchSemanticsNodes().isNotEmpty() }
            if (!onboardingGone()) {
                compose.focusWindowOf(compose.onNodeWithTag(ONBOARDING_TAG))
                compose.onNodeWithTag(ONBOARDING_SKIP_TAG).performClick()
            }
            compose.waitUntil(5_000) { onboardingGone() }
            assertEquals("skipping asks nothing", emptyList<String>(), registry.asked)
            assertTrue(preferences.permissionOnboarding().completed)
        }
        // The next launch (a new model on the same preferences) does not show it again.
        withModel(preferences = preferences) { model ->
            show(model, registry) { PermissionOnboardingHost(model) }
            compose.waitForModel { model.gatewaysLoaded.value }
            compose.waitForIdle()
            assertTrue(onboardingGone())
        }
    }

    @Test
    fun allowingAsksTheSystemOnceAndMovesOn() {
        val preferences = InMemoryPreferences()
        val registry = AnsweringRegistry(grant = true)
        withModel(preferences = preferences) { model ->
            show(model, registry) { PermissionOnboardingHost(model) }
            waitForStep(PermissionStep.LocalNetwork)
            compose.onNodeWithTag(ONBOARDING_ALLOW_TAG).performClick()
            waitForStep(PermissionStep.Notifications)
            assertEquals(listOf(LOCAL_NETWORK_PERMISSION_NAME), registry.asked)
            assertTrue(PermissionStep.LocalNetwork in preferences.permissionOnboarding().requested)

            compose.onNodeWithTag(ONBOARDING_ALLOW_TAG).performClick()
            compose.waitUntil(5_000) {
                registry.asked.size == 2 &&
                    compose.onAllNodesWithTag(onboardingStepTag(PermissionStep.Notifications)).fetchSemanticsNodes().isEmpty()
            }
            assertEquals(Manifest.permission.POST_NOTIFICATIONS, registry.asked[1])
            assertEquals(
                setOf(PermissionStep.LocalNetwork, PermissionStep.Notifications),
                preferences.permissionOnboarding().handled,
            )
        }
    }

    @Test
    fun aRefusalMovesOnWithoutAskingAgainAndSettingsOffersToGrantIt() {
        val preferences = InMemoryPreferences()
        val registry = AnsweringRegistry(grant = false)
        withModel(preferences = preferences) { model ->
            show(model, registry) {
                Column {
                    PermissionsSection(model)
                    PermissionOnboardingHost(model)
                }
            }
            waitForStep(PermissionStep.LocalNetwork)
            compose.onNodeWithTag(ONBOARDING_ALLOW_TAG).performClick()
            waitForStep(PermissionStep.Notifications)
            assertEquals(listOf(LOCAL_NETWORK_PERMISSION_NAME), registry.asked)

            // Refused, with Android no longer showing its dialog ("don't ask again"): Settings sends
            // the owner to the system's page for the app.
            compose.onNodeWithTag(permissionRowTag(PermissionStep.LocalNetwork))
                .assert(hasText(text(R.string.permission_state_denied), substring = true))
            compose.onNodeWithTag(permissionSettingsTag(PermissionStep.LocalNetwork)).assertIsDisplayed()
            assertTrue(compose.onAllNodesWithTag(permissionGrantTag(PermissionStep.LocalNetwork)).fetchSemanticsNodes().isEmpty())
        }
    }

    @Test
    fun settingsListsEachPermissionWithItsState() {
        val preferences = InMemoryPreferences(permissionOnboarding = PermissionOnboardingRecord(completed = true))
        val registry = AnsweringRegistry(grant = true)
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        withModel(preferences = preferences) { model ->
            show(model, registry) { PermissionsSection(model) }
            compose.waitUntil(5_000) {
                compose.onAllNodesWithTag(permissionRowTag(PermissionStep.LocalNetwork)).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag(permissionRowTag(PermissionStep.Notifications))
                .assert(hasText(text(R.string.permission_state_granted), substring = true))
            assertTrue(compose.onAllNodesWithTag(permissionGrantTag(PermissionStep.Notifications)).fetchSemanticsNodes().isEmpty())
            compose.onNodeWithTag(permissionRowTag(PermissionStep.LocalNetwork))
                .assert(hasText(text(R.string.permission_state_not_requested), substring = true))

            // Grant asks the system; allowed, the row says so and the button goes.
            compose.onNodeWithTag(permissionGrantTag(PermissionStep.LocalNetwork)).performClick()
            compose.waitUntil(5_000) {
                compose.onAllNodesWithTag(permissionGrantTag(PermissionStep.LocalNetwork)).fetchSemanticsNodes().isEmpty()
            }
            assertEquals(listOf(LOCAL_NETWORK_PERMISSION_NAME), registry.asked)
            compose.onNodeWithTag(permissionRowTag(PermissionStep.LocalNetwork))
                .assert(hasText(text(R.string.permission_state_granted), substring = true))
        }
    }

    @Test
    fun aFailedConnectWithoutLocalNetworkSaysSoWithAllow() {
        val lan = GatewayConfig(
            id = "lan", name = "Home", endpoint = "ws://192.168.1.5:8642/api/ws", authToken = null,
            operatorName = "Ana", isActive = true, mode = "remote", sshHost = null, sshUser = null,
            sshPort = null, sshKeyPath = null, sshRemotePort = null, credentialKind = "session_token",
            runsOnThisMac = false,
        )
        val registry = AnsweringRegistry(grant = true)
        val preferences = InMemoryPreferences(permissionOnboarding = PermissionOnboardingRecord(completed = true))
        withModel(
            gateways = listOf(lan),
            preferences = preferences,
            client = { core ->
                object : HermesClientInterface by core {
                    override suspend fun connect(gatewayId: String) {
                        throw IllegalStateException("connection error: Connection timed out")
                    }
                }
            },
        ) { model ->
            show(model, registry) { AngelosApp(model) }
            compose.waitUntil(5_000) {
                model.stateFor("lan") is ConnectionState.Failed &&
                    compose.onAllNodesWithTag(GATEWAY_ALLOW_LOCAL_NETWORK_TAG).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNode(hasText(text(R.string.connection_needs_local_network))).assertIsDisplayed()
            assertTrue(
                "the reason replaces the generic failure",
                compose.onAllNodes(hasText("Connection timed out", substring = true)).fetchSemanticsNodes().isEmpty(),
            )

            compose.onNodeWithTag(GATEWAY_ALLOW_LOCAL_NETWORK_TAG).performClick()
            compose.waitUntil(5_000) {
                compose.onAllNodesWithTag(GATEWAY_ALLOW_LOCAL_NETWORK_TAG).fetchSemanticsNodes().isEmpty()
            }
            assertEquals(listOf(LOCAL_NETWORK_PERMISSION_NAME), registry.asked)
        }
    }
}
